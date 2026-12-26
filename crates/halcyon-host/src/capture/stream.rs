//! PipeWire consumer on its own thread (DMA-BUF only), adapted from spikes/pw-dmabuf.
//!
//! Negotiation: EnumFormat pods per pixel format with the
//! importable modifiers (MANDATORY|DONT_FIXATE), at a fixed size for the virtual monitor (it
//! becomes the monitor's size) and at any size for a window (Mutter picks a buffer that fits
//! every size the window can take, and says with VideoCrop which part the window fills);
//! Mutter fixates and emits Format twice (ignore the unfixated one); we answer with Buffers
//! (explicit sync preferred) and Meta (Header, VideoCrop, VideoDamage, SyncTimeline).
//!
//! Threading (new): the PipeWire loop runs on this thread; Vulkan stays on the frame thread.
//! `process` drains the queue, requeues empties at once and puts the newest real frame into a
//! one-slot mailbox (an untaken older frame is requeued: latest wins). The frame thread takes
//! the frame, imports/copies it, and sends `Cmd::Release` back through a pipewire channel; the
//! buffer is requeued here. `remove_buffer` drops the buffer from the shared `live` map (the
//! frame thread checks it under the same lock before touching buffer memory) and tells the
//! frame thread to forget the import (`Event::Forget`). Import cache keys are per-buffer
//! serials, never fd numbers (fds are reused after renegotiation).
//!
//! No MemFd/SHM fallback here: the demo is about the zero-copy path.

use std::collections::HashMap;
use std::io::Cursor;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
use pipewire as pw;
use pw::spa;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::video::{VideoFlags, VideoFormat, VideoInfoRaw};
use pw::spa::pod::{
    ChoiceValue, Object, Pod, Property, PropertyFlags, Value, serialize::PodSerializer,
};
use pw::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Rectangle, SpaTypes};
use pw::sys as pw_sys;
use spa::sys as spa_sys;

use super::dmabuf::{self, DmaBufPlane, ModifierInfo, PixFmt};
use crate::bridge::activation_stage;

fn spa_video_format(f: PixFmt) -> VideoFormat {
    match f {
        PixFmt::BGRx => VideoFormat::BGRx,
        PixFmt::BGRA => VideoFormat::BGRA,
        PixFmt::RGBx => VideoFormat::RGBx,
        PixFmt::RGBA => VideoFormat::RGBA,
    }
}

fn pix_fmt(f: VideoFormat) -> Option<PixFmt> {
    PixFmt::ALL.into_iter().find(|p| spa_video_format(*p) == f)
}

fn serialize(obj: Object) -> Vec<u8> {
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(obj))
        .expect("pod serialize")
        .0
        .into_inner()
}

fn prop(key: u32, value: Value) -> Property {
    Property::new(key, value)
}

/// EnumFormat pod. `modifiers = Some(..)` => DMA-BUF offer, `None` => shm offer.
fn enum_format(fmt: PixFmt, size: Option<(u32, u32)>, modifiers: Option<&[ModifierInfo]>) -> Vec<u8> {
    let mut props = vec![
        prop(FormatProperties::MediaType.as_raw(), Value::Id(spa::utils::Id(MediaType::Video.as_raw()))),
        prop(
            FormatProperties::MediaSubtype.as_raw(),
            Value::Id(spa::utils::Id(MediaSubtype::Raw.as_raw())),
        ),
        prop(
            FormatProperties::VideoFormat.as_raw(),
            Value::Id(spa::utils::Id(spa_video_format(fmt).as_raw())),
        ),
    ];
    if let Some(mods) = modifiers {
        let list: Vec<i64> = mods.iter().map(|m| m.modifier as i64).collect();
        props.push(Property {
            key: FormatProperties::VideoModifier.as_raw(),
            // MANDATORY: only match producers that do modifiers.
            // DONT_FIXATE: leave the pick to the allocating side (Mutter).
            flags: PropertyFlags::MANDATORY | PropertyFlags::DONT_FIXATE,
            value: Value::Choice(ChoiceValue::Long(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Enum { default: list[0], alternatives: list.clone() },
            ))),
        });
    }
    props.push(prop(
        FormatProperties::VideoSize.as_raw(),
        match size {
            Some((width, height)) => Value::Rectangle(Rectangle { width, height }),
            None => Value::Choice(ChoiceValue::Rectangle(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Range {
                    default: Rectangle { width: 3840, height: 2160 },
                    min: Rectangle { width: 1, height: 1 },
                    max: Rectangle { width: MAX_WINDOW_BUFFER, height: MAX_WINDOW_BUFFER },
                },
            ))),
        },
    ));
    props.push(prop(
        FormatProperties::VideoFramerate.as_raw(),
        Value::Choice(ChoiceValue::Fraction(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Range {
                default: Fraction { num: 0, denom: 1 },
                min: Fraction { num: 0, denom: 1 },
                max: Fraction { num: 1000, denom: 1 },
            },
        ))),
    ));
    props.push(prop(
        FormatProperties::VideoMaxFramerate.as_raw(),
        Value::Choice(ChoiceValue::Fraction(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Range {
                // Becomes the virtual monitor's refresh rate (Mutter picks the default).
                default: Fraction { num: max_fps(), denom: 1 },
                min: Fraction { num: 1, denom: 1 },
                max: Fraction { num: 1000, denom: 1 },
            },
        ))),
    ));
    serialize(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: props,
    })
}

/// Largest buffer side accepted for a window stream (px).
const MAX_WINDOW_BUFFER: u32 = 8192;
/// Buffers per stream. Mutter allocates the maximum it is offered, and they are most of a
/// stream's memory: one waits in the mailbox, one is being copied, one is Mutter's to draw.
const BUFFERS: i32 = 3;

fn max_fps() -> u32 {
    MAX_FPS.load(Ordering::Relaxed)
}

/// The stream's maxFramerate default; Mutter makes it the virtual monitor's refresh rate.
pub static MAX_FPS: AtomicU32 = AtomicU32::new(60);

fn flags_int(v: i32) -> Value {
    Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), ChoiceEnum::Flags { default: v, flags: vec![] })))
}

fn buffers_param(dmabuf: bool, size: (u32, u32), explicit_sync: bool) -> Vec<u8> {
    
    let data_type = if dmabuf {
        1 << spa_sys::SPA_DATA_DmaBuf
    } else {
        (1 << spa_sys::SPA_DATA_MemFd) | (1 << spa_sys::SPA_DATA_MemPtr)
    };
    let mut props = vec![
        prop(
            spa_sys::SPA_PARAM_BUFFERS_buffers,
            Value::Choice(ChoiceValue::Int(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Range { default: BUFFERS, min: 2, max: BUFFERS },
            ))),
        ),
        prop(spa_sys::SPA_PARAM_BUFFERS_dataType, flags_int(data_type)),
    ];
    if !dmabuf {
        let stride = size.0 as i32 * 4;
        props.push(prop(spa_sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)));
        props.push(prop(spa_sys::SPA_PARAM_BUFFERS_stride, Value::Int(stride)));
        props.push(prop(spa_sys::SPA_PARAM_BUFFERS_size, Value::Int(stride * size.1 as i32)));
    }
    if explicit_sync {
        props.push(prop(
            spa_sys::SPA_PARAM_BUFFERS_metaType,
            flags_int(1 << spa_sys::SPA_META_SyncTimeline),
        ));
    }
    serialize(Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: spa::param::ParamType::Buffers.as_raw(),
        properties: props,
    })
}

fn meta_param(ty: u32, size: Value) -> Vec<u8> {
    serialize(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: spa::param::ParamType::Meta.as_raw(),
        properties: vec![
            prop(spa_sys::SPA_PARAM_META_type, Value::Id(spa::utils::Id(ty))),
            prop(spa_sys::SPA_PARAM_META_size, size),
        ],
    })
}

#[derive(Clone, Copy, Debug)]
pub struct Negotiated {
    pub fmt: PixFmt,
    pub width: u32,
    pub height: u32,
    pub modifier: u64,
}

/// Explicit-sync info of one frame (SPA_META_SyncTimeline + two SyncObj datas).
#[derive(Clone, Copy, Debug)]
pub struct ExplicitSync {
    pub acquire_fd: RawFd,
    pub acquire_point: u64,
    pub release_fd: RawFd,
    pub release_point: u64,
    /// Points into the buffer's meta memory; only touch it under the `live` lock.
    pub timeline_meta: usize,
}

/// A dequeued buffer with fresh content, handed to the frame thread.
#[derive(Debug)]
pub struct Frame {
    /// The part of the buffer that holds the picture: x, y, width, height.
    pub crop: [u32; 4],
    /// The `pw_buffer` pointer (as usize so it can cross threads).
    pub pwb: usize,
    /// Unique per PipeWire buffer allocation; the import cache key.
    pub serial: u64,
    pub neg: Negotiated,
    pub planes: Vec<DmaBufPlane>,
    pub sync: Option<ExplicitSync>,
    /// Keeps the fds in `planes` and `sync` open.
    _fds: Fds,
}

/// Our own duplicates of a buffer's fds, one per `spa_data` (`None` for memory without one).
/// PipeWire may close its fds shortly before it says that the buffer is gone.
type Fds = Arc<Vec<Option<OwnedFd>>>;

/// Frame thread -> PipeWire thread.
enum Cmd {
    /// Done with this buffer: requeue it (if it still exists).
    Release { pwb: usize, serial: u64 },
    Dashboard(DashboardUpdate),
    /// Whether the desktop is to send frames.
    Active(bool),
    Quit,
}

pub(crate) enum DashboardUpdate {
    Resize { size: (u32, u32), job: u64 },
    TileReady { size: (u32, u32), job: u64 },
}

// The bridge learns the offer from LayoutChanged. Route it to the capture of
// that producer node without sending work through the XR frame loop.
type DashboardStreams = HashMap<u32, pw::channel::Sender<Cmd>>;
static DASHBOARD_STREAMS: LazyLock<Mutex<DashboardStreams>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn update_dashboard(node: u32, update: DashboardUpdate) -> bool {
    let sender = DASHBOARD_STREAMS.lock().unwrap().get(&node).cloned();
    sender.is_some_and(|tx| tx.send(Cmd::Dashboard(update)).is_ok())
}

/// PipeWire thread -> frame thread.
#[derive(Debug)]
pub enum Event {
    Format(Negotiated),
    /// The buffer with this serial is gone: drop its import.
    Forget(u64),
    StreamError(String),
}

/// Shared between the threads.
pub struct Shared {
    /// Live buffers: pw_buffer pointer -> serial.
    pub live: Mutex<HashMap<usize, u64>>,
    pub mailbox: Mutex<Option<Frame>>,
    /// Counters (monotonic).
    pub frames_received: AtomicU64,
    pub empty_buffers: AtomicU64,
    pub superseded: AtomicU64,
}

pub struct Capture {
    pub shared: Arc<Shared>,
    pub events: mpsc::Receiver<Event>,
    cmd: pw::channel::Sender<Cmd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Capture {
    /// `size`: the virtual monitor's size, or `None` for a window (does not wait for the
    /// connection then; failures arrive as [`Event::StreamError`]).
    pub fn start(
        node_id: u32,
        size: Option<(u32, u32)>,
        modifiers: Arc<Modifiers>,
        explicit_sync_ok: bool,
    ) -> Result<Self> {
        let shared = Arc::new(Shared {
            live: Mutex::new(HashMap::new()),
            mailbox: Mutex::new(None),
            frames_received: AtomicU64::new(0),
            empty_buffers: AtomicU64::new(0),
            superseded: AtomicU64::new(0),
        });
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = pw::channel::channel::<Cmd>();
        let (ready_tx, ready_rx) = mpsc::channel();
        let sh = shared.clone();
        let dashboard_cmd = cmd_tx.clone();
        let thread = std::thread::Builder::new().name("pipewire".into()).spawn(move || {
            DASHBOARD_STREAMS.lock().unwrap().insert(node_id, dashboard_cmd);
            let result = run(node_id, size, modifiers, explicit_sync_ok, sh, ev_tx.clone(), cmd_rx, ready_tx);
            DASHBOARD_STREAMS.lock().unwrap().remove(&node_id);
            if let Err(e) = result {
                log::error!("pipewire thread: {e:#}");
                let _ = ev_tx.send(Event::StreamError(format!("{e:#}")));
            }
        })?;
        if size.is_some() {
            match ready_rx.recv() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => anyhow::bail!("PipeWire connect failed: {e}"),
                Err(_) => anyhow::bail!("PipeWire thread died during setup"),
            }
        }
        Ok(Self { shared, events: ev_rx, cmd: cmd_tx, thread: Some(thread) })
    }

    pub fn take_frame(&self) -> Option<Frame> {
        self.shared.mailbox.lock().unwrap().take()
    }

    pub fn release(&self, f: &Frame) {
        let _ = self.cmd.send(Cmd::Release { pwb: f.pwb, serial: f.serial });
    }

    /// Without frames the stream stays connected, and so does the monitor that it keeps.
    pub fn set_active(&self, on: bool) {
        let _ = self.cmd.send(Cmd::Active(on));
    }

    pub fn stop(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = self.cmd.send(Cmd::Quit);
            let _ = t.join();
        }
    }

    /// Stops without waiting for the thread, so the frame loop doesn't stall.
    pub fn stop_later(&mut self) {
        if self.thread.take().is_some() {
            let _ = self.cmd.send(Cmd::Quit);
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

pub type Modifiers = HashMap<PixFmt, Vec<ModifierInfo>>;

struct LoopState {
    fds: HashMap<usize, Fds>,
    modifiers: Arc<Modifiers>,
    size: Option<(u32, u32)>,
    explicit_sync_ok: bool,
    format: Option<Negotiated>,
    resize_job: u64,
    resized_frame_job: u64,
    tile_frames: HashMap<u64, ((u32, u32), Instant)>,
    next_serial: u64,
    shared: Arc<Shared>,
    events: mpsc::Sender<Event>,
    layout_logged: bool,
}

fn as_pods(bufs: &[Vec<u8>]) -> Vec<&Pod> {
    bufs.iter().map(|b| Pod::from_bytes(b).expect("pod")).collect()
}

fn format_offers(modifiers: &Modifiers, size: Option<(u32, u32)>) -> Vec<Vec<u8>> {
    let need = size.unwrap_or((MAX_WINDOW_BUFFER, MAX_WINDOW_BUFFER));
    PixFmt::ALL.into_iter().filter_map(|fmt| {
        let compatible: Vec<_> = modifiers.get(&fmt)?.iter().copied()
            .filter(|m| m.max_extent.0 >= need.0 && m.max_extent.1 >= need.1)
            .collect();
        (!compatible.is_empty()).then(|| enum_format(fmt, size, Some(&compatible)))
    }).collect()
}

#[allow(clippy::too_many_arguments)]
fn run(
    node_id: u32,
    size: Option<(u32, u32)>,
    modifiers: Arc<Modifiers>,
    explicit_sync_ok: bool,
    shared: Arc<Shared>,
    events: mpsc::Sender<Event>,
    cmd_rx: pw::channel::Receiver<Cmd>,
    ready: mpsc::Sender<std::result::Result<(), String>>,
) -> Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = match context.connect_rc(None) {
        Ok(c) => c,
        Err(e) => {
            let _ = ready.send(Err(format!("{e}")));
            return Err(e.into());
        }
    };
    let state = std::rc::Rc::new(std::cell::RefCell::new(LoopState {
        fds: HashMap::new(),
        modifiers,
        size,
        explicit_sync_ok,
        format: None,
        resize_job: 0,
        resized_frame_job: 0,
        tile_frames: HashMap::new(),
        next_serial: 1,
        shared: shared.clone(),
        events,
        layout_logged: false,
    }));
    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "halcyon-xr-dashboard",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;
    let (s1, s2, s3, s4) = (state.clone(), state.clone(), state.clone(), state.clone());
    let _listener = stream
        .add_local_listener::<()>()
        .state_changed(|_, _, old, new| log::info!("pipewire stream state {old:?} -> {new:?}"))
        .param_changed(move |stream, _, id, param| on_param_changed(stream, &s1, id, param))
        .add_buffer(move |_, _, buf| on_add_buffer(&s2, buf))
        .remove_buffer(move |_, _, buf| on_remove_buffer(&s3, buf))
        .process(move |stream, _| on_process(stream, &s4))
        .register()?;

    let pods_bytes = format_offers(&state.borrow().modifiers, size);
    if pods_bytes.is_empty() {
        let _ = ready.send(Err("no importable modifiers".into()));
        anyhow::bail!("no importable modifiers");
    }
    let mut pods = as_pods(&pods_bytes);
    if let Err(e) = stream.connect(
        spa::utils::Direction::Input,
        Some(node_id),
        pw::stream::StreamFlags::AUTOCONNECT,
        &mut pods,
    ) {
        let _ = ready.send(Err(format!("{e}")));
        return Err(e.into());
    }
    let _ = ready.send(Ok(()));

    let ml = mainloop.clone();
    let st_cmd = state.clone();
    let stream_cmd = stream.clone();
    let _rx = cmd_rx.attach(mainloop.loop_(), move |cmd| match cmd {
        Cmd::Release { pwb, serial } => {
            let st = st_cmd.borrow();
            let live = st.shared.live.lock().unwrap();
            if live.get(&pwb) == Some(&serial) {
                unsafe { pw_sys::pw_stream_queue_buffer(stream_cmd.as_raw_ptr(), pwb as *mut pw_sys::pw_buffer) };
            }
        }
        Cmd::Dashboard(DashboardUpdate::Resize { size, job }) => {
            let mut st = st_cmd.borrow_mut();
            if st.size == Some(size) {
                return;
            }
            let offers = format_offers(&st.modifiers, Some(size));
            if offers.is_empty() {
                activation_stage(job, "resize_unsupported");
                log::warn!("no importable format for dashboard size {}x{}", size.0, size.1);
                return;
            }
            let previous = st.size;
            st.size = Some(size);
            st.resize_job = job;
            st.resized_frame_job = 0;
            drop(st);
            activation_stage(job, "pipewire_resize_offered");
            if let Err(e) = stream_cmd.update_params(&mut as_pods(&offers)) {
                let mut st = st_cmd.borrow_mut();
                st.size = previous;
                st.resize_job = 0;
                activation_stage(job, "pipewire_resize_failed");
                log::warn!("requesting dashboard size {}x{}: {e}", size.0, size.1);
            }
        }
        Cmd::Dashboard(DashboardUpdate::TileReady { size, job }) => {
            st_cmd.borrow_mut().tile_frames.insert(job, (size, Instant::now()));
        }
        Cmd::Active(on) => {
            if let Err(e) = stream_cmd.set_active(on) {
                log::warn!("stream {node_id}: {} failed: {e}", if on { "resuming" } else { "pausing" });
            }
        }
        Cmd::Quit => ml.quit(),
    });

    mainloop.run();
    // Drop a frame still waiting in the mailbox (it is requeued implicitly by disconnect).
    shared.mailbox.lock().unwrap().take();
    let _ = stream.disconnect();
    log::info!("pipewire thread: stream disconnected");
    Ok(())
}

fn on_param_changed(stream: &pw::stream::Stream, state: &std::rc::Rc<std::cell::RefCell<LoopState>>, id: u32, param: Option<&Pod>) {
    let Some(param) = param else { return };
    if id != spa::param::ParamType::Format.as_raw() {
        return;
    }
    let mut info = VideoInfoRaw::new();
    if info.parse(param).is_err() {
        log::warn!("unparseable Format");
        return;
    }
    let Some(fmt) = pix_fmt(info.format()) else {
        log::error!("unexpected format {:?}", info.format());
        return;
    };
    if !info.flags().contains(VideoFlags::MODIFIER) {
        log::error!("producer did not pick a DMA-BUF format (no modifier); this demo has no SHM path");
        return;
    }
    let neg = Negotiated { fmt, width: info.size().width, height: info.size().height, modifier: info.modifier() };
    log::info!(
        "stream Format: {:?} (DRM {}) {}x{} modifier={} maxFramerate={}/{}",
        neg.fmt,
        neg.fmt.drm_name(),
        neg.width,
        neg.height,
        dmabuf::modifier_name(neg.modifier),
        info.max_framerate().num,
        info.max_framerate().denom,
    );
    if info.flags().contains(VideoFlags::MODIFIER_FIXATION_REQUIRED) {
        log::info!("  modifier not fixated yet -> waiting for the producer to fixate");
        return;
    }
    let mut st = state.borrow_mut();
    if Some((neg.width, neg.height)) == st.size && st.resize_job != 0 {
        activation_stage(st.resize_job, "pipewire_format_fixed");
        st.resized_frame_job = std::mem::take(&mut st.resize_job);
    }
    st.format = Some(neg);
    st.layout_logged = false;
    let _ = st.events.send(Event::Format(neg));
    let size = (neg.width, neg.height);
    let sync = st.explicit_sync_ok;
    drop(st);
    let mut params = Vec::new();
    if sync {
        params.push(buffers_param(true, size, true));
    }
    params.push(buffers_param(true, size, false));
    params.push(meta_param(spa_sys::SPA_META_Header, Value::Int(std::mem::size_of::<spa_sys::spa_meta_header>() as i32)));
    let region = std::mem::size_of::<spa_sys::spa_meta_region>() as i32;
    params.push(meta_param(spa_sys::SPA_META_VideoCrop, Value::Int(region)));
    params.push(meta_param(
        spa_sys::SPA_META_VideoDamage,
        Value::Choice(ChoiceValue::Int(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Range { default: region * 16, min: region, max: region * 16 },
        ))),
    ));
    if sync {
        params.push(meta_param(
            spa_sys::SPA_META_SyncTimeline,
            Value::Int(std::mem::size_of::<spa_sys::spa_meta_sync_timeline>() as i32),
        ));
    }
    let mut pods = as_pods(&params);
    if let Err(e) = stream.update_params(&mut pods) {
        log::error!("update_params(Buffers/Meta): {e}");
    }
}

fn on_add_buffer(state: &std::rc::Rc<std::cell::RefCell<LoopState>>, buf: *mut pw_sys::pw_buffer) {
    let mut st = state.borrow_mut();
    let serial = st.next_serial;
    st.next_serial += 1;
    let sb = unsafe { &*(*buf).buffer };
    let datas = unsafe { std::slice::from_raw_parts(sb.datas, sb.n_datas as usize) };
    let fds = datas.iter().map(|d| {
        let fd = unsafe { libc::fcntl(RawFd::try_from(d.fd).unwrap_or(-1), libc::F_DUPFD_CLOEXEC, 0) };
        (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
    });
    st.fds.insert(buf as usize, Arc::new(fds.collect()));
    st.shared.live.lock().unwrap().insert(buf as usize, serial);
}

fn on_remove_buffer(state: &std::rc::Rc<std::cell::RefCell<LoopState>>, buf: *mut pw_sys::pw_buffer) {
    let mut st = state.borrow_mut();
    st.fds.remove(&(buf as usize));
    let serial = st.shared.live.lock().unwrap().remove(&(buf as usize));
    {
        let mut mb = st.shared.mailbox.lock().unwrap();
        if mb.as_ref().is_some_and(|f| f.pwb == buf as usize) {
            mb.take();
        }
    }
    if let Some(serial) = serial {
        let _ = st.events.send(Event::Forget(serial));
    }
}

unsafe fn find_meta(sb: *mut spa_sys::spa_buffer, ty: u32) -> Option<&'static mut spa_sys::spa_meta> {
    unsafe {
        let metas = std::slice::from_raw_parts_mut((*sb).metas, (*sb).n_metas as usize);
        metas.iter_mut().find(|m| m.type_ == ty && !m.data.is_null())
    }
}

fn on_process(stream: &pw::stream::Stream, state: &std::rc::Rc<std::cell::RefCell<LoopState>>) {
    let raw = stream.as_raw_ptr();
    let mut st = state.borrow_mut();
    loop {
        let b = unsafe { pw_sys::pw_stream_dequeue_buffer(raw) };
        if b.is_null() {
            break;
        }
        match unsafe { make_frame(&mut st, b) } {
            Some(frame) => {
                let size = (frame.neg.width, frame.neg.height);
                if Some(size) == st.size && st.resized_frame_job != 0 {
                    activation_stage(std::mem::take(&mut st.resized_frame_job), "pipewire_first_resized_buffer");
                }
                st.tile_frames.retain(|&job, (expected, ready)| {
                    if ready.elapsed() > Duration::from_secs(5) {
                        activation_stage(job, "capture_frame_timeout");
                        return false;
                    }
                    // Layout reports rounded logical monitor dimensions.
                    if expected.0.abs_diff(size.0) <= 2 && expected.1.abs_diff(size.1) <= 2 {
                        activation_stage(job, "capture_first_buffer_after_tile_layout");
                        return false;
                    }
                    true
                });
                st.shared.frames_received.fetch_add(1, Ordering::Relaxed);
                let old = st.shared.mailbox.lock().unwrap().replace(frame);
                if let Some(old) = old {
                    st.shared.superseded.fetch_add(1, Ordering::Relaxed);
                    unsafe { pw_sys::pw_stream_queue_buffer(raw, old.pwb as *mut pw_sys::pw_buffer) };
                }
            }
            None => unsafe {
                pw_sys::pw_stream_queue_buffer(raw, b);
            },
        }
    }
}

/// Returns a frame for buffers with fresh DMA-BUF content, None for empty/corrupted ones.
unsafe fn make_frame(st: &mut LoopState, pwb: *mut pw_sys::pw_buffer) -> Option<Frame> {
    let neg = st.format?;
    let sb = unsafe { (*pwb).buffer };
    let datas = unsafe { std::slice::from_raw_parts((*sb).datas, (*sb).n_datas as usize) };
    if datas.is_empty() {
        return None;
    }
    if !st.layout_logged {
        st.layout_logged = true;
        let desc: Vec<String> = datas
            .iter()
            .map(|d| {
                let c = unsafe { &*d.chunk };
                format!("{{type={} fd={} offset={} stride={} size={}}}", data_type_name(d.type_), d.fd, c.offset, c.stride, c.size)
            })
            .collect();
        log::info!("stream buffer layout: n_datas={} {desc:?}", datas.len());
    }
    if let Some(m) = unsafe { find_meta(sb, spa_sys::SPA_META_Header) } {
        let h = unsafe { &*(m.data as *const spa_sys::spa_meta_header) };
        if h.flags & spa_sys::SPA_META_HEADER_FLAG_CORRUPTED != 0 {
            st.shared.empty_buffers.fetch_add(1, Ordering::Relaxed);
            return None;
        }
    }
    let chunk0 = unsafe { &*datas[0].chunk };
    if datas[0].type_ != spa_sys::SPA_DATA_DmaBuf
        || chunk0.size == 0
        || chunk0.flags & spa_sys::SPA_CHUNK_FLAG_CORRUPTED as i32 != 0
    {
        st.shared.empty_buffers.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let serial = *st.shared.live.lock().unwrap().get(&(pwb as usize))?;
    let fds = st.fds.get(&(pwb as usize))?.clone();
    let of_type = |ty| {
        datas.iter().zip(fds.iter()).filter(move |(d, _)| d.type_ == ty).map(|(d, fd)| Some((d, fd.as_ref()?.as_raw_fd())))
    };
    let planes: Vec<DmaBufPlane> = of_type(spa_sys::SPA_DATA_DmaBuf)
        .map(|p| {
            let (d, fd) = p?;
            let c = unsafe { &*d.chunk };
            Some(DmaBufPlane { fd, offset: c.offset, stride: c.stride as u32 })
        })
        .collect::<Option<_>>()?;
    let syncobjs: Vec<RawFd> = of_type(spa_sys::SPA_DATA_SyncObj).map(|p| Some(p?.1)).collect::<Option<_>>()?;
    let sync = match (unsafe { find_meta(sb, spa_sys::SPA_META_SyncTimeline) }, syncobjs.as_slice()) {
        (Some(m), &[acquire_fd, release_fd]) => {
            let tl = unsafe { &*(m.data as *const spa_sys::spa_meta_sync_timeline) };
            Some(ExplicitSync {
                acquire_fd,
                acquire_point: tl.acquire_point,
                release_fd,
                release_point: tl.release_point,
                timeline_meta: m.data as usize,
            })
        }
        _ => None,
    };
    let crop = unsafe { find_meta(sb, spa_sys::SPA_META_VideoCrop) }
        .map(|m| unsafe { &*(m.data as *const spa_sys::spa_meta_region) }.region)
        .map(|r| (r.position.x.max(0) as u32, r.position.y.max(0) as u32, r.size.width, r.size.height));
    let crop = clamp_crop(crop, (neg.width, neg.height));
    Some(Frame { crop, pwb: pwb as usize, serial, neg, planes, sync, _fds: fds })
}

/// The picture inside a buffer of `size`; all of it without a (non-empty) crop.
fn clamp_crop(crop: Option<(u32, u32, u32, u32)>, size: (u32, u32)) -> [u32; 4] {
    match crop {
        Some((x, y, w, h)) if w > 0 && h > 0 && x < size.0 && y < size.1 => [x, y, w.min(size.0 - x), h.min(size.1 - y)],
        _ => [0, 0, size.0, size.1],
    }
}

/// Promise to signal the release point (clears SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE).
/// Caller must hold the `live` lock and have checked the buffer is still live.
pub unsafe fn promise_release(meta: usize) {
    let tl = unsafe { &mut *(meta as *mut spa_sys::spa_meta_sync_timeline) };
    tl.flags &= !spa_sys::SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE;
}

fn data_type_name(t: u32) -> &'static str {
    match t {
        spa_sys::SPA_DATA_MemPtr => "MemPtr",
        spa_sys::SPA_DATA_MemFd => "MemFd",
        spa_sys::SPA_DATA_DmaBuf => "DmaBuf",
        spa_sys::SPA_DATA_MemId => "MemId",
        spa_sys::SPA_DATA_SyncObj => "SyncObj",
        _ => "?",
    }
}


#[cfg(test)]
mod tests {
    use super::clamp_crop;

    #[test]
    fn a_crop_stays_inside_the_buffer_and_an_empty_one_means_everything() {
        let buffer = (4608, 2592);
        assert_eq!(clamp_crop(Some((0, 0, 3845, 2168)), buffer), [0, 0, 3845, 2168]);
        assert_eq!(clamp_crop(Some((4000, 0, 3845, 9000)), buffer), [4000, 0, 608, 2592]);
        assert_eq!(clamp_crop(Some((0, 0, 0, 0)), buffer), [0, 0, 4608, 2592]);
        assert_eq!(clamp_crop(Some((5000, 0, 10, 10)), buffer), [0, 0, 4608, 2592]);
        assert_eq!(clamp_crop(None, buffer), [0, 0, 4608, 2592]);
    }
}
