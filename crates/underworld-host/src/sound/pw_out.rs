//! The PipeWire side of [`super::Sound`]: one playback stream on its own thread.
//!
//! Format: 48 kHz stereo f32 (PipeWire converts to the device). Without `RT_PROCESS`, so
//! `process` runs on this thread's main loop, the same thread as the request channel and the
//! idle timer: the mixer is shared through an `Rc<RefCell<_>>`, no locks. Each cycle fills the
//! frames the graph asks for (`requested`), so the added latency is about one quantum.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::spa::pod::Pod;
use pw::stream::{StreamFlags, StreamState};

use super::Msg;
use super::synth::{Bank, Mixer, RATE};

const CHANNELS: usize = 2;
/// The stream goes inactive after this long without a sound (lets the sink suspend).
const IDLE: Duration = Duration::from_secs(8);

/// Process cycles run (the silent smoke test checks the stream really runs).
pub(super) static CYCLES: AtomicU64 = AtomicU64::new(0);

pub(super) fn run(rx: pw::channel::Receiver<Msg>, dead: Arc<AtomicBool>) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::MEDIA_ROLE => "Event",
        *pw::keys::MEDIA_NAME => "UI sounds",
        *pw::keys::APP_NAME => "Underworld",
        *pw::keys::APP_ID => "underworld",
        *pw::keys::NODE_NAME => "underworld-sounds",
        *pw::keys::NODE_DESCRIPTION => "Underworld",
        *pw::keys::NODE_LATENCY => "256/48000",
        *pw::keys::AUDIO_CHANNELS => "2",
    };
    let stream = pw::stream::StreamRc::new(core, "Underworld", props)?;
    let mixer = Rc::new(RefCell::new(Mixer::new(Bank::new(RATE))));
    let t0 = Instant::now();
    let now_ns = move || t0.elapsed().as_nanos() as u64;

    let mut scratch: Vec<f32> = Vec::new();
    let dead_l = dead.clone();
    let _listener = stream
        .add_local_listener_with_user_data(mixer.clone())
        .state_changed(move |_, _, _old, new| match new {
            StreamState::Error(e) => {
                if !dead_l.swap(true, Ordering::Relaxed) {
                    log::warn!("[sound] playback stream error ({e}); UI sounds off");
                }
            }
            s => log::debug!("[sound] stream {s:?}"),
        })
        .process(move |stream, mixer| {
            let Some(mut buf) = stream.dequeue_buffer() else { return };
            CYCLES.fetch_add(1, Ordering::Relaxed);
            let requested = buf.requested() as usize;
            let Some(d) = buf.datas_mut().first_mut() else { return };
            let stride = 4 * CHANNELS;
            let frames = match d.data() {
                Some(bytes) => {
                    let max = bytes.len() / stride;
                    let frames = if requested > 0 { requested.min(max) } else { max };
                    scratch.resize(frames * CHANNELS, 0.0);
                    mixer.borrow_mut().fill(&mut scratch, CHANNELS, now_ns());
                    for (b, s) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&scratch) {
                        b.copy_from_slice(&s.to_le_bytes());
                    }
                    frames
                }
                None => 0,
            };
            let chunk = d.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as _;
            *chunk.size_mut() = (stride * frames) as _;
        })
        .register()?;

    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(RATE);
    info.set_channels(CHANNELS as u32);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
    position[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    info.set_position(position);
    let values: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: spa::param::ParamType::EnumFormat.as_raw(),
            properties: info.into(),
        }),
    )
    .map_err(|_| pw::Error::CreationFailed)?
    .0
    .into_inner();
    let mut params = [Pod::from_bytes(&values).ok_or(pw::Error::CreationFailed)?];
    // Inactive until the first sound.
    stream.connect(spa::utils::Direction::Output, None, StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::INACTIVE, &mut params)?;
    log::info!("[sound] UI sounds ready (PipeWire stream \"Underworld\", role Event)");

    let active = Rc::new(Cell::new(false));
    let last = Rc::new(Cell::new(Instant::now()));
    let _rx = {
        let (ml, mixer, stream, active, last) = (mainloop.clone(), mixer.clone(), stream.clone(), active.clone(), last.clone());
        rx.attach(mainloop.loop_(), move |msg| match msg {
            Msg::Quit => ml.quit(),
            Msg::Play(p) => {
                mixer.borrow_mut().start(p, now_ns());
                last.set(Instant::now());
                if !active.get() {
                    active.set(true);
                    if let Err(e) = stream.set_active(true) {
                        log::debug!("[sound] activate: {e}");
                    }
                }
            }
        })
    };
    let timer = {
        let (mixer, stream, active, last) = (mixer.clone(), stream.clone(), active.clone(), last.clone());
        mainloop.loop_().add_timer(move |_| {
            if active.get() && mixer.borrow().idle() && last.get().elapsed() >= IDLE {
                active.set(false);
                let _ = stream.set_active(false);
            }
        })
    };
    let _ = timer.update_timer(Some(Duration::from_secs(1)), Some(Duration::from_secs(1)));
    mainloop.run();
    Ok(())
}
