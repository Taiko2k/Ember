//! Plays what is in the [`Ring`] through PipeWire: a stream of its own, apart from the one for the
//! short sounds ([`super::super::pw_out`]), which are an "Event" and not "Music" to the desktop.
//!
//! Like that one it names no device, so it plays on the desktop's current output. That is the one
//! chosen in Underworld's settings: while Underworld runs, `panels::audio` makes it the desktop's.
//! PipeWire moves the stream along when that changes.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::spa::pod::Pod;
use pw::stream::{StreamFlags, StreamState};

use super::Output;
use super::ring::{Feed, Frame, RATE, Ring};

/// Silent for this long, the stream stops, so that the device can sleep.
const IDLE: Duration = Duration::from_secs(3);

enum Msg {
    Wake,
    Quit,
}

pub struct PipeWire {
    tx: pw::channel::Sender<Msg>,
    dead: Arc<AtomicBool>,
}

impl Output for PipeWire {
    fn wake(&self) {
        let _ = self.tx.send(Msg::Wake);
    }

    fn dead(&self) -> bool {
        self.dead.load(SeqCst)
    }
}

impl Drop for PipeWire {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
    }
}

pub fn start(ring: Arc<Ring>) -> Arc<dyn Output> {
    let (tx, rx) = pw::channel::channel::<Msg>();
    let dead = Arc::new(AtomicBool::new(false));
    let d = dead.clone();
    let spawned = std::thread::Builder::new().name("player-out".into()).spawn(move || {
        if let Err(e) = run(rx, &ring) {
            log::warn!("[player] no PipeWire playback ({e})");
        }
        ring.asleep.store(true, SeqCst);
        d.store(true, SeqCst);
    });
    if let Err(e) = spawned {
        log::warn!("[player] cannot start the output thread ({e})");
        dead.store(true, SeqCst);
    }
    Arc::new(PipeWire { tx, dead })
}

fn run(rx: pw::channel::Receiver<Msg>, ring: &Arc<Ring>) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::MEDIA_ROLE => "Music",
        // Not the file's name: other programs can read this.
        *pw::keys::MEDIA_NAME => "Audio file",
        *pw::keys::APP_NAME => "Underworld",
        *pw::keys::APP_ID => "underworld",
        *pw::keys::NODE_NAME => "underworld-player",
        *pw::keys::NODE_DESCRIPTION => "Underworld",
        *pw::keys::NODE_LATENCY => "1024/48000",
        *pw::keys::AUDIO_CHANNELS => "2",
    };
    let stream = pw::stream::StreamRc::new(core, "Underworld player", props)?;
    let ml = mainloop.clone();
    let connected = Cell::new(false);
    let _listener = stream
        .add_local_listener_with_user_data(Feed::new(ring.clone()))
        .state_changed(move |_, _, _, new| match new {
            StreamState::Error(_) => ml.quit(),
            // The server is gone.
            StreamState::Unconnected if connected.get() => ml.quit(),
            StreamState::Unconnected => {}
            _ => connected.set(true),
        })
        // On PipeWire's realtime thread.
        .process(|stream, feed| {
            let Some(mut buf) = stream.dequeue_buffer() else { return };
            let requested = buf.requested() as usize;
            let Some(d) = buf.datas_mut().first_mut() else { return };
            let stride = size_of::<Frame>();
            if let Ok(t) = stream.time() {
                let rate = t.rate();
                let frames = t.delay().max(0) as f64 * rate.num as f64 / rate.denom.max(1) as f64 * RATE as f64;
                // The first of these frames is heard after that. Nothing real takes longer than two
                // seconds.
                feed.late((frames + requested as f64).min(2.0 * RATE as f64) as u64);
            }
            let mut size = 0;
            if let Some(bytes) = d.data() {
                let max = bytes.len() / stride;
                let frames = if requested > 0 { requested.min(max) } else { max };
                size = frames * stride;
                let mut part = [[0.0; 2]; 256];
                for bytes in bytes[..size].chunks_mut(part.len() * stride) {
                    let part = &mut part[..bytes.len() / stride];
                    feed.fill(part);
                    for (b, s) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(part.iter().flatten()) {
                        b.copy_from_slice(&s.to_le_bytes());
                    }
                }
            }
            let chunk = d.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as _;
            *chunk.size_mut() = size as _;
        })
        .register()?;

    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(RATE);
    info.set_channels(2);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
    position[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    info.set_position(position);
    let format = spa::pod::Value::Object(spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    });
    let bytes = spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &format).map_err(|_| pw::Error::CreationFailed)?.0.into_inner();
    let mut params = [Pod::from_bytes(&bytes).ok_or(pw::Error::CreationFailed)?];
    let flags = StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::INACTIVE | StreamFlags::RT_PROCESS;
    stream.connect(spa::utils::Direction::Output, None, flags, &mut params)?;

    let last = Rc::new(Cell::new(Instant::now()));
    let _rx = {
        let (ml, stream, ring, last) = (mainloop.clone(), stream.clone(), ring.clone(), last.clone());
        rx.attach(mainloop.loop_(), move |msg| match msg {
            Msg::Quit => ml.quit(),
            Msg::Wake => {
                last.set(Instant::now());
                if ring.asleep.swap(false, SeqCst) && stream.set_active(true).is_err() {
                    ml.quit();
                }
            }
        })
    };
    let ring = ring.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if ring.playing.load(SeqCst) {
            last.set(Instant::now());
        } else if last.get().elapsed() >= IDLE && !ring.asleep.swap(true, SeqCst) {
            let _ = stream.set_active(false);
        }
    });
    let _ = timer.update_timer(Some(Duration::from_millis(500)), Some(Duration::from_millis(500)));
    mainloop.run();
    Ok(())
}
