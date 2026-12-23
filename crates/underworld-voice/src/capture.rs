//! PipeWire capture: one short-lived thread per recording, 16 kHz mono f32.

use crate::{audio, VoiceEvent};
use pipewire as pw;
use pw::{properties::properties, spa};
use spa::param::format::{MediaSubtype, MediaType};
use spa::param::format_utils;
use spa::pod::Pod;
use std::sync::mpsc::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const MAX_SECS: usize = 60; // hard cap on a single recording

pub struct Capture {
    quit: pw::channel::Sender<()>,
    thread: JoinHandle<()>,
    buf: Arc<Mutex<Vec<f32>>>,
}

struct Ud {
    frozen: Arc<AtomicBool>,
    rate: u32,
    channels: u32,
    buf: Arc<Mutex<Vec<f32>>>,
    ev: Sender<VoiceEvent>,
    last_level: Instant,
    acc_sq: f32,
    acc_n: usize,
}

impl Capture {
    pub fn spawn(source: Option<String>, ev: Sender<VoiceEvent>, frozen: Arc<AtomicBool>) -> anyhow::Result<Self> {
        let buf = Arc::new(Mutex::new(Vec::with_capacity(16_000 * 10)));
        let (quit_tx, quit_rx) = pw::channel::channel::<()>();
        let b2 = buf.clone();
        let thread = std::thread::Builder::new().name("voice-capture".into()).spawn(move || {
            if let Err(e) = run(source, b2, quit_rx, ev.clone(), frozen) {
                let _ = ev.send(VoiceEvent::Error(format!("pipewire: {e}")));
            }
        })?;
        Ok(Self { quit: quit_tx, thread, buf })
    }

    /// A recording that is already there.
    #[cfg(test)]
    pub fn of(samples: Vec<f32>) -> Self {
        Self { quit: pw::channel::channel().0, thread: std::thread::spawn(|| {}), buf: Arc::new(Mutex::new(samples)) }
    }

    /// Copy of the samples captured so far.
    pub fn snapshot(&self) -> Vec<f32> {
        self.buf.lock().unwrap().clone()
    }

    pub fn request_stop(&self) {
        let _ = self.quit.send(());
    }

    /// Wait for the capture thread and take the samples (16 kHz mono).
    pub fn join(self) -> Vec<f32> {
        let _ = self.thread.join();
        std::mem::take(&mut *self.buf.lock().unwrap())
    }
}

fn run(
    source: Option<String>,
    buf: Arc<Mutex<Vec<f32>>>,
    quit_rx: pw::channel::Receiver<()>,
    ev: Sender<VoiceEvent>,
    frozen: Arc<AtomicBool>,
) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let _quit = {
        let ml = mainloop.clone();
        quit_rx.attach(mainloop.loop_(), move |_| ml.quit())
    };

    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Communication",
        *pw::keys::NODE_NAME => "underworld-voice",
        *pw::keys::NODE_LATENCY => "320/16000",
    };
    if let Some(s) = source {
        // "<sink>.monitor": capture what a sink plays.
        if let Some(sink) = s.strip_suffix(".monitor") {
            props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
            props.insert(*pw::keys::TARGET_OBJECT, sink.to_string());
        } else {
            props.insert(*pw::keys::TARGET_OBJECT, s);
        }
    }
    let stream = pw::stream::StreamBox::new(&core, "underworld-voice", props)?;

    let ud = Ud { frozen, rate: 16_000, channels: 1, buf, ev, last_level: Instant::now(), acc_sq: 0.0, acc_n: 0 };
    let _l = stream
        .add_local_listener_with_user_data(ud)
        .param_changed(|_, ud, id, param| {
            let Some(param) = param else { return };
            if id != pw::spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Ok((mt, ms)) = format_utils::parse_format(param) else { return };
            if mt != MediaType::Audio || ms != MediaSubtype::Raw {
                return;
            }
            let mut info = spa::param::audio::AudioInfoRaw::default();
            if info.parse(param).is_ok() {
                ud.rate = info.rate().max(1);
                ud.channels = info.channels().max(1);
                log::debug!("capture format: {} Hz, {} ch", ud.rate, ud.channels);
            }
        })
        .process(|stream, ud| {
            let Some(mut b) = stream.dequeue_buffer() else { return };
            if ud.frozen.load(Ordering::Relaxed) {
                return;
            }
            let datas = b.datas_mut();
            let Some(d) = datas.first_mut() else { return };
            let size = d.chunk().size() as usize;
            let Some(bytes) = d.data() else { return };
            let bytes = &bytes[..size.min(bytes.len())];
            let ch = ud.channels as usize;
            // interleaved f32 -> mono
            let mut mono: Vec<f32> = bytes
                .chunks_exact(4 * ch)
                .map(|fr| {
                    let mut s = 0.0;
                    for c in 0..ch {
                        s += f32::from_le_bytes(fr[c * 4..c * 4 + 4].try_into().unwrap());
                    }
                    s / ch as f32
                })
                .collect();
            if ud.rate != 16_000 {
                mono = audio::resample_linear(&mono, ud.rate, 16_000);
            }
            for s in &mono {
                ud.acc_sq += s * s;
            }
            ud.acc_n += mono.len();
            {
                let mut g = ud.buf.lock().unwrap();
                if g.len() < MAX_SECS * 16_000 {
                    g.extend_from_slice(&mono);
                }
            }
            if ud.last_level.elapsed() >= Duration::from_millis(50) && ud.acc_n > 0 {
                let rms = (ud.acc_sq / ud.acc_n as f32).sqrt();
                let db = 20.0 * rms.max(1e-6).log10();
                let level = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
                let _ = ud.ev.send(VoiceEvent::Recording { level });
                ud.last_level = Instant::now();
                ud.acc_sq = 0.0;
                ud.acc_n = 0;
            }
        })
        .register()?;

    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(16_000);
    info.set_channels(1);
    let obj = pw::spa::pod::Object {
        type_: pw::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: pw::spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    let values: Vec<u8> = pw::spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &pw::spa::pod::Value::Object(obj),
    )
    .unwrap()
    .0
    .into_inner();
    let mut params = [Pod::from_bytes(&values).unwrap()];
    stream.connect(
        spa::utils::Direction::Input,
        None,
        pw::stream::StreamFlags::AUTOCONNECT
            | pw::stream::StreamFlags::MAP_BUFFERS
            | pw::stream::StreamFlags::RT_PROCESS,
        &mut params,
    )?;
    mainloop.run();
    Ok(())
}
