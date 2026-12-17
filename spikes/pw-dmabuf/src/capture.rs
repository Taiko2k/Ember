//! PipeWire consumer: format negotiation (DMA-BUF + modifiers, MemFd fallback),
//! buffer handling, import cache and statistics.
//!
//! Negotiation, as seen from the consumer:
//! 1. `connect()` with EnumFormat pods: per pixel format one pod carrying
//!    `VideoModifier` (flags MANDATORY|DONT_FIXATE, enum of importable modifiers),
//!    followed by the same formats *without* a modifier (=> shared memory).
//!    The size is fixed: for a Mutter virtual monitor it *is* the monitor size.
//! 2. Mutter (the producer, it allocates) fixates the modifier and emits Format.
//! 3. In `param_changed(Format)` we answer with Buffers (dataType DmaBuf or
//!    MemFd), and Meta (Header, VideoDamage, SyncTimeline).
//! 4. `process`: dequeue all, keep the newest, requeue the rest.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::rc::Rc;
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

use crate::gpu::{self, DmaBufPlane, FrameSync, Gpu, ImportedImage, ModifierInfo, PixFmt};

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
fn enum_format(fmt: PixFmt, size: (u32, u32), modifiers: Option<&[ModifierInfo]>) -> Vec<u8> {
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
        Value::Rectangle(Rectangle { width: size.0, height: size.1 }),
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

fn max_fps() -> u32 {
    std::env::var("MAX_FPS").ok().and_then(|v| v.parse().ok()).unwrap_or(60)
}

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
                ChoiceEnum::Range { default: 4, min: 2, max: 16 },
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
    pub modifier: Option<u64>,
    pub framerate: Fraction,
    pub max_framerate: Fraction,
}

/// Per-phase counters (reset by the driver in main.rs).
#[derive(Default, Debug, Clone)]
pub struct Stats {
    pub process_calls: u64,
    pub frames: u64,           // buffers with fresh content
    pub empty: u64,            // buffers with no new content (size 0 / corrupted / cursor-only)
    pub empty_header_corrupted: u64,
    pub empty_chunk_size0: u64,
    pub empty_chunk_corrupted: u64,
    pub superseded: u64,       // dequeued but immediately requeued because a newer one existed
    pub damage_rects: u64,
    pub full_damage: u64,
    pub imports: u64,          // cache misses
    pub import_time: Duration, // total time of cache misses
    pub cache_hits: u64,
    pub sync_time: Duration,   // sync_file export+import or syncobj lookup
    pub gpu_time: Duration,    // acquire/release submission until fence
    pub max_gpu_time: Duration,
    pub explicit_sync_frames: u64,
    pub implicit_sync_frames: u64,
    pub memfd_frames: u64,
    pub first_frame: Option<Instant>,
    pub last_frame: Option<Instant>,
}

pub struct State {
    pub gpu: Gpu,
    pub modifiers: HashMap<PixFmt, Vec<ModifierInfo>>,
    pub size: (u32, u32),
    pub format: Option<Negotiated>,
    pub format_changes: u32,
    /// Imported VkImages keyed by the fd of the buffer's first plane.
    cache: HashMap<RawFd, ImportedImage>,
    pub stats: Stats,
    /// When set, the next DMA-BUF frame is copied out and written as PNG here.
    pub png_request: Option<PathBuf>,
    pub png_written: Vec<PathBuf>,
    pub sync_offered: bool,
    pub buffer_layout_logged: bool,
    pub errors: Vec<String>,
}

impl State {
    pub fn new(gpu: Gpu, modifiers: HashMap<PixFmt, Vec<ModifierInfo>>, size: (u32, u32)) -> Self {
        Self {
            gpu,
            modifiers,
            size,
            format: None,
            format_changes: 0,
            cache: HashMap::new(),
            stats: Stats::default(),
            png_request: None,
            png_written: Vec::new(),
            sync_offered: false,
            buffer_layout_logged: false,
            errors: Vec::new(),
        }
    }

    /// All EnumFormat pods, DMA-BUF variants first.
    pub fn format_pods(&self) -> Vec<Vec<u8>> {
        let mut v = Vec::new();
        let force_shm = std::env::var_os("FORCE_SHM").is_some();
        for f in PixFmt::ALL {
            if force_shm {
                break;
            }
            if let Some(m) = self.modifiers.get(&f).filter(|m| !m.is_empty()) {
                v.push(enum_format(f, self.size, Some(m)));
            }
        }
        for f in PixFmt::ALL {
            v.push(enum_format(f, self.size, None));
        }
        v
    }

    pub fn clear_cache(&mut self) {
        for (_, img) in self.cache.drain() {
            self.gpu.destroy_image(img);
        }
    }
}

pub type Shared = Rc<RefCell<State>>;

fn as_pods(bufs: &[Vec<u8>]) -> Vec<&Pod> {
    bufs.iter().map(|b| Pod::from_bytes(b).expect("pod")).collect()
}

pub fn connect(stream: &pw::stream::Stream, state: &Shared, node_id: u32) -> Result<()> {
    let bufs = state.borrow().format_pods();
    let mut pods = as_pods(&bufs);
    stream.connect(
        spa::utils::Direction::Input,
        Some(node_id),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut pods,
    )?;
    Ok(())
}

/// Ask for a new size: re-announce EnumFormat with the new fixed size.
/// For a virtual monitor Mutter resizes the monitor and renegotiates.
pub fn request_size(stream: &pw::stream::Stream, state: &Shared, size: (u32, u32)) -> Result<()> {
    state.borrow_mut().size = size;
    let bufs = state.borrow().format_pods();
    let mut pods = as_pods(&bufs);
    stream.update_params(&mut pods)?;
    Ok(())
}

pub fn on_param_changed(stream: &pw::stream::Stream, state: &Shared, id: u32, param: Option<&Pod>) {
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
    let dmabuf = info.flags().contains(VideoFlags::MODIFIER);
    let neg = Negotiated {
        fmt,
        width: info.size().width,
        height: info.size().height,
        modifier: dmabuf.then(|| info.modifier()),
        framerate: info.framerate(),
        max_framerate: info.max_framerate(),
    };
    log::info!(
        "Format: {:?} (DRM {}) {}x{} modifier={} framerate={}/{} max={}/{} flags={:?}",
        neg.fmt,
        neg.fmt.drm_name(),
        neg.width,
        neg.height,
        neg.modifier.map(gpu::modifier_name).unwrap_or_else(|| "none (shm)".into()),
        neg.framerate.num,
        neg.framerate.denom,
        neg.max_framerate.num,
        neg.max_framerate.denom,
        info.flags()
    );
    if info.flags().contains(VideoFlags::MODIFIER_FIXATION_REQUIRED) {
        // Mutter first reports the intersected (unfixated) modifier list, then
        // fixates it itself (it allocates) and emits Format again. Wait for that.
        log::info!("  modifier not fixated yet -> waiting for the producer to fixate");
        return;
    }

    let mut st = state.borrow_mut();
    st.clear_cache();
    st.format = Some(neg);
    st.format_changes += 1;
    st.buffer_layout_logged = false;

    let size = (neg.width, neg.height);
    let sync = dmabuf && st.gpu.opaque_fd_timeline_ok && std::env::var_os("NO_EXPLICIT_SYNC").is_none();
    st.sync_offered = sync;
    let mut params = Vec::new();
    if sync {
        params.push(buffers_param(dmabuf, size, true)); // preferred: explicit sync
    }
    params.push(buffers_param(dmabuf, size, false)); // fallback: implicit sync
    params.push(meta_param(spa_sys::SPA_META_Header, Value::Int(std::mem::size_of::<spa_sys::spa_meta_header>() as i32)));
    let region = std::mem::size_of::<spa_sys::spa_meta_region>() as i32;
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
    drop(st);
    let mut pods = as_pods(&params);
    if let Err(e) = stream.update_params(&mut pods) {
        log::error!("update_params(Buffers/Meta): {e}");
    }
}

/// A buffer is going away (renegotiation/teardown): drop its import.
pub fn on_remove_buffer(state: &Shared, buf: *mut pw_sys::pw_buffer) {
    unsafe {
        let sb = (*buf).buffer;
        if sb.is_null() || (*sb).n_datas == 0 {
            return;
        }
        let datas = std::slice::from_raw_parts((*sb).datas, (*sb).n_datas as usize);
        let mut st = state.borrow_mut();
        if let Some(img) = st.cache.remove(&(datas[0].fd as RawFd)) {
            st.gpu.destroy_image(img);
        }
        for d in datas.iter().filter(|d| d.type_ == spa_sys::SPA_DATA_SyncObj) {
            st.gpu.forget_timeline(d.fd as RawFd);
        }
    }
}

unsafe fn find_meta(sb: *mut spa_sys::spa_buffer, ty: u32) -> Option<&'static mut spa_sys::spa_meta> {
    unsafe {
        let metas = std::slice::from_raw_parts_mut((*sb).metas, (*sb).n_metas as usize);
        metas.iter_mut().find(|m| m.type_ == ty && !m.data.is_null())
    }
}

pub fn on_process(stream: &pw::stream::Stream, state: &Shared) {
    let raw = stream.as_raw_ptr();
    // Drain the queue and keep only the newest buffer.
    let mut newest: *mut pw_sys::pw_buffer = std::ptr::null_mut();
    let mut superseded = 0;
    loop {
        let b = unsafe { pw_sys::pw_stream_dequeue_buffer(raw) };
        if b.is_null() {
            break;
        }
        if !newest.is_null() {
            unsafe { pw_sys::pw_stream_queue_buffer(raw, newest) };
            superseded += 1;
        }
        newest = b;
    }
    let mut st = state.borrow_mut();
    st.stats.process_calls += 1;
    st.stats.superseded += superseded;
    if newest.is_null() {
        return;
    }
    if let Err(e) = unsafe { handle_buffer(&mut st, newest) } {
        log::error!("frame: {e:#}");
        if st.errors.len() < 20 {
            st.errors.push(format!("{e:#}"));
        }
    }
    drop(st);
    unsafe { pw_sys::pw_stream_queue_buffer(raw, newest) };
}

unsafe fn handle_buffer(st: &mut State, pwb: *mut pw_sys::pw_buffer) -> Result<()> {
    let Some(neg) = st.format else { return Ok(()) };
    let sb = unsafe { (*pwb).buffer };
    let datas = unsafe { std::slice::from_raw_parts((*sb).datas, (*sb).n_datas as usize) };
    if datas.is_empty() {
        return Ok(());
    }

    if !st.buffer_layout_logged {
        st.buffer_layout_logged = true;
        let desc: Vec<String> = datas
            .iter()
            .map(|d| {
                let c = unsafe { &*d.chunk };
                format!(
                    "{{type={} fd={} mapoffset={} maxsize={} chunk.offset={} chunk.stride={} chunk.size={}}}",
                    data_type_name(d.type_), d.fd, d.mapoffset, d.maxsize, c.offset, c.stride, c.size
                )
            })
            .collect();
        let metas: Vec<String> = unsafe { std::slice::from_raw_parts((*sb).metas, (*sb).n_metas as usize) }
            .iter()
            .map(|m| format!("{}({}B)", meta_name(m.type_), m.size))
            .collect();
        log::info!("buffer layout: n_datas={} datas={desc:?} metas={metas:?}", datas.len());
    }

    // Header meta: producer may flag corrupted frames.
    if let Some(m) = unsafe { find_meta(sb, spa_sys::SPA_META_Header) } {
        let h = unsafe { &*(m.data as *const spa_sys::spa_meta_header) };
        if h.flags & spa_sys::SPA_META_HEADER_FLAG_CORRUPTED != 0 {
            st.stats.empty += 1;
            st.stats.empty_header_corrupted += 1;
            return Ok(());
        }
    }
    let chunk0 = unsafe { &*datas[0].chunk };
    if chunk0.size == 0 || chunk0.flags & spa_sys::SPA_CHUNK_FLAG_CORRUPTED as i32 != 0 {
        // Mutter sends these e.g. for cursor-only updates.
        st.stats.empty += 1;
        if chunk0.size == 0 {
            st.stats.empty_chunk_size0 += 1;
        } else {
            st.stats.empty_chunk_corrupted += 1;
        }
        return Ok(());
    }

    // Damage meta: array of spa_meta_region, terminated by a zero-size region.
    if let Some(m) = unsafe { find_meta(sb, spa_sys::SPA_META_VideoDamage) } {
        let n = m.size as usize / std::mem::size_of::<spa_sys::spa_meta_region>();
        let regions = unsafe { std::slice::from_raw_parts(m.data as *const spa_sys::spa_meta_region, n) };
        for r in regions {
            if r.region.size.width == 0 || r.region.size.height == 0 {
                break;
            }
            st.stats.damage_rects += 1;
            if r.region.size.width >= neg.width && r.region.size.height >= neg.height {
                st.stats.full_damage += 1;
            }
        }
    }

    let now = Instant::now();
    st.stats.frames += 1;
    st.stats.first_frame.get_or_insert(now);
    st.stats.last_frame = Some(now);

    match datas[0].type_ {
        spa_sys::SPA_DATA_DmaBuf => unsafe { handle_dmabuf(st, neg, sb, datas) },
        spa_sys::SPA_DATA_MemFd | spa_sys::SPA_DATA_MemPtr => {
            st.stats.memfd_frames += 1;
            if let Some(path) = st.png_request.take() {
                let d = &datas[0];
                let c = unsafe { &*d.chunk };
                let base = d.data as *const u8;
                anyhow::ensure!(!base.is_null(), "MemFd not mapped");
                let bytes = unsafe {
                    std::slice::from_raw_parts(base.add(c.offset as usize), c.size as usize)
                };
                crate::write_png(&path, neg.width, neg.height, c.stride as usize, neg.fmt.is_bgr(), bytes)?;
                st.png_written.push(path);
            }
            Ok(())
        }
        t => anyhow::bail!("unexpected data type {}", data_type_name(t)),
    }
}

unsafe fn handle_dmabuf(
    st: &mut State,
    neg: Negotiated,
    sb: *mut spa_sys::spa_buffer,
    datas: &[spa_sys::spa_data],
) -> Result<()> {
    let modifier = neg.modifier.unwrap_or(0);
    let planes: Vec<DmaBufPlane> = datas
        .iter()
        .filter(|d| d.type_ == spa_sys::SPA_DATA_DmaBuf)
        .map(|d| {
            let c = unsafe { &*d.chunk };
            DmaBufPlane { fd: d.fd as RawFd, offset: c.offset, stride: c.stride as u32 }
        })
        .collect();
    let key = planes[0].fd;

    // Import once per PipeWire buffer.
    if !st.cache.contains_key(&key) {
        let t = Instant::now();
        let img = st.gpu.import_dmabuf(neg.fmt.vk(), neg.width, neg.height, modifier, &planes)?;
        let dt = t.elapsed();
        log::info!(
            "imported dmabuf fd={key} planes={} disjoint={} in {:.3} ms",
            planes.len(),
            img.disjoint,
            dt.as_secs_f64() * 1e3
        );
        st.stats.imports += 1;
        st.stats.import_time += dt;
        st.cache.insert(key, img);
    } else {
        st.stats.cache_hits += 1;
    }

    // Sync model: explicit if the producer attached a SyncTimeline + 2 syncobjs.
    let syncobjs: Vec<&spa_sys::spa_data> =
        datas.iter().filter(|d| d.type_ == spa_sys::SPA_DATA_SyncObj).collect();
    let timeline = unsafe { find_meta(sb, spa_sys::SPA_META_SyncTimeline) };
    let sync = match (timeline, syncobjs.as_slice()) {
        (Some(m), [acq, rel]) => {
            let tl = unsafe { &mut *(m.data as *mut spa_sys::spa_meta_sync_timeline) };
            // We promise to signal the release point.
            tl.flags &= !spa_sys::SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE;
            st.stats.explicit_sync_frames += 1;
            FrameSync::Explicit {
                acquire_fd: acq.fd as RawFd,
                acquire_point: tl.acquire_point,
                release_fd: rel.fd as RawFd,
                release_point: tl.release_point,
            }
        }
        _ => {
            st.stats.implicit_sync_frames += 1;
            FrameSync::Implicit { dmabuf_fd: key }
        }
    };

    let png = st.png_request.take();
    let readback = match &png {
        Some(_) => Some(st.gpu.create_readback(neg.width, neg.height)?),
        None => None,
    };
    let img = st.cache.get(&key).expect("cached");
    let (sync_cost, gpu_cost) = st.gpu.consume(img, sync, readback.as_ref())?;
    st.stats.sync_time += sync_cost;
    st.stats.gpu_time += gpu_cost;
    st.stats.max_gpu_time = st.stats.max_gpu_time.max(gpu_cost);

    if let (Some(path), Some(rb)) = (png, readback) {
        let bytes = st.gpu.read_back(&rb)?;
        st.gpu.destroy_readback(rb);
        crate::write_png(&path, neg.width, neg.height, neg.width as usize * 4, neg.fmt.is_bgr(), &bytes)?;
        log::info!("wrote {}", path.display());
        st.png_written.push(path);
    }
    Ok(())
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

fn meta_name(t: u32) -> &'static str {
    match t {
        spa_sys::SPA_META_Header => "Header",
        spa_sys::SPA_META_VideoCrop => "VideoCrop",
        spa_sys::SPA_META_VideoDamage => "VideoDamage",
        spa_sys::SPA_META_Bitmap => "Bitmap",
        spa_sys::SPA_META_Cursor => "Cursor",
        spa_sys::SPA_META_Control => "Control",
        spa_sys::SPA_META_Busy => "Busy",
        spa_sys::SPA_META_VideoTransform => "VideoTransform",
        spa_sys::SPA_META_SyncTimeline => "SyncTimeline",
        _ => "?",
    }
}
