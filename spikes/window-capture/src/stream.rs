//! One stream: format negotiation with a free or fixed size, the crop metadata that says which
//! part of the buffer is the window, and a zero-copy import per buffer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use anyhow::{Result, ensure};
use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::video::{VideoFlags, VideoFormat, VideoInfoRaw};
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value, serialize::PodSerializer};
use pw::spa::sys as spa_sys;
use pw::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle, SpaTypes};
use pw::sys as pw_sys;

use crate::gpu::{DmaBufPlane, FrameSync, Gpu, ImportedImage, PixFmt};

type Crop = (u32, u32, u32, u32); // x, y, w, h

struct State {
    label: String,
    gpu: Rc<RefCell<Gpu>>,
    added: Instant,
    first_frame: bool,
    size: (u32, u32),
    modifier: u64,
    images: HashMap<RawFd, ImportedImage>,
    crop: Option<Crop>,
    has_crop_meta: bool,
    shot: Option<PathBuf>,
    frames: u64,
    formats: u64,
    since: Instant,
}

pub struct Capture {
    // Dropped before the state its callbacks use.
    _listener: pw::stream::StreamListener<()>,
    stream: pw::stream::StreamRc,
    state: Rc<RefCell<State>>,
}

fn pod(type_: SpaTypes, id: ParamType, properties: Vec<Property>) -> Vec<u8> {
    let object = Object { type_: type_.as_raw(), id: id.as_raw(), properties };
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(object)).expect("pod").0.into_inner()
}

fn range<T: pw::spa::pod::CanonicalFixedSizedPod>(default: T, min: T, max: T) -> Choice<T> {
    Choice(ChoiceFlags::empty(), ChoiceEnum::Range { default, min, max })
}

fn format_pod(mods: &[i64], size: Option<(u32, u32)>) -> Vec<u8> {
    let rect = |width, height| Rectangle { width, height };
    let fps = |num| Fraction { num, denom: 1 };
    let id = |v| Value::Id(Id(v));
    let size = match size {
        Some((w, h)) => Value::Rectangle(rect(w, h)),
        None => Value::Choice(ChoiceValue::Rectangle(range(rect(3840, 2160), rect(1, 1), rect(16384, 16384)))),
    };
    let p = |key: FormatProperties, value| Property::new(key.as_raw(), value);
    pod(SpaTypes::ObjectParamFormat, ParamType::EnumFormat, vec![
        p(FormatProperties::MediaType, id(MediaType::Video.as_raw())),
        p(FormatProperties::MediaSubtype, id(MediaSubtype::Raw.as_raw())),
        p(FormatProperties::VideoFormat, id(VideoFormat::BGRx.as_raw())),
        Property {
            key: FormatProperties::VideoModifier.as_raw(),
            flags: PropertyFlags::MANDATORY | PropertyFlags::DONT_FIXATE,
            value: Value::Choice(ChoiceValue::Long(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Enum { default: mods[0], alternatives: mods.to_vec() },
            ))),
        },
        p(FormatProperties::VideoSize, size),
        p(FormatProperties::VideoFramerate, Value::Choice(ChoiceValue::Fraction(range(fps(0), fps(0), fps(1000))))),
        p(FormatProperties::VideoMaxFramerate, Value::Choice(ChoiceValue::Fraction(range(fps(60), fps(1), fps(1000))))),
    ])
}

fn max_buffers() -> i32 {
    std::env::var("BUFFERS").ok().and_then(|v| v.parse().ok()).unwrap_or(3)
}

fn buffer_pods() -> Vec<Vec<u8>> {
    let flags = |v| Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), ChoiceEnum::Flags { default: v, flags: vec![] })));
    let meta = |ty, size: usize| {
        pod(SpaTypes::ObjectParamMeta, ParamType::Meta, vec![
            Property::new(spa_sys::SPA_PARAM_META_type, Value::Id(Id(ty))),
            Property::new(spa_sys::SPA_PARAM_META_size, Value::Int(size as i32)),
        ])
    };
    vec![
        // Mutter takes the maximum, and the buffers dominate the memory of a window stream.
        pod(SpaTypes::ObjectParamBuffers, ParamType::Buffers, vec![
            Property::new(spa_sys::SPA_PARAM_BUFFERS_buffers, Value::Choice(ChoiceValue::Int(range(max_buffers(), 2, max_buffers())))),
            Property::new(spa_sys::SPA_PARAM_BUFFERS_dataType, flags(1 << spa_sys::SPA_DATA_DmaBuf)),
            Property::new(spa_sys::SPA_PARAM_BUFFERS_metaType, flags(1 << spa_sys::SPA_META_SyncTimeline)),
        ]),
        meta(spa_sys::SPA_META_Header, size_of::<spa_sys::spa_meta_header>()),
        meta(spa_sys::SPA_META_VideoCrop, size_of::<spa_sys::spa_meta_region>()),
        meta(spa_sys::SPA_META_SyncTimeline, size_of::<spa_sys::spa_meta_sync_timeline>()),
    ]
}

fn pods(bytes: &[Vec<u8>]) -> Vec<&Pod> {
    bytes.iter().map(|b| Pod::from_bytes(b).expect("pod")).collect()
}

impl Capture {
    pub fn connect(
        core: &pw::core::CoreRc,
        gpu: Rc<RefCell<Gpu>>,
        mods: &[i64],
        label: &str,
        node: u32,
        size: Option<(u32, u32)>,
    ) -> Result<Self> {
        let now = Instant::now();
        let state = Rc::new(RefCell::new(State {
            label: label.into(),
            gpu,
            added: now,
            first_frame: true,
            size: (0, 0),
            modifier: 0,
            images: HashMap::new(),
            crop: None,
            has_crop_meta: false,
            shot: None,
            frames: 0,
            formats: 0,
            since: now,
        }));
        let stream = pw::stream::StreamRc::new(core.clone(), "underworld-window-capture-spike", pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        })?;
        let (s1, s2, s3, s4) = (state.clone(), state.clone(), state.clone(), state.clone());
        let listener = stream
            .add_local_listener::<()>()
            .state_changed(move |_, _, _, new| {
                if let pw::stream::StreamState::Error(e) = new {
                    println!("{{\"event\":\"stream-error\",\"label\":{:?},\"text\":{e:?}}}", s4.borrow().label);
                }
            })
            .param_changed(move |stream, _, id, param| {
                if id == ParamType::Format.as_raw()
                    && let Some(param) = param
                {
                    s1.borrow_mut().format(stream, param);
                }
            })
            .remove_buffer(move |_, _, buf| s2.borrow_mut().forget(buf))
            .process(move |stream, _| process(stream, &s3))
            .register()?;
        let bytes = [format_pod(mods, size)];
        stream.connect(Direction::Input, Some(node), pw::stream::StreamFlags::AUTOCONNECT, &mut pods(&bytes))?;
        Ok(Self { _listener: listener, stream, state })
    }

    pub fn set_active(&self, on: bool) -> Result<()> {
        Ok(self.stream.set_active(on)?)
    }

    pub fn request_shot(&self, file: PathBuf) {
        self.state.borrow_mut().shot = Some(file);
    }

    pub fn take_stats(&self) -> String {
        let mut s = self.state.borrow_mut();
        let secs = s.since.elapsed().as_secs_f64();
        let (x, y, w, h) = s.crop.unwrap_or_default();
        let text = format!(
            "{{\"label\":{:?},\"fps\":{:.1},\"buffer\":[{},{}],\"buffers\":{},\"crop\":[{x},{y},{w},{h}],\"crop_meta\":{},\"formats\":{}}}",
            s.label, s.frames as f64 / secs, s.size.0, s.size.1, s.images.len(), s.has_crop_meta, s.formats
        );
        s.frames = 0;
        s.formats = 0;
        s.since = Instant::now();
        text
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.stream.disconnect();
        let mut s = self.state.borrow_mut();
        for (_, img) in std::mem::take(&mut s.images) {
            s.gpu.borrow().destroy_image(img);
        }
    }
}

fn process(stream: &pw::stream::Stream, state: &Rc<RefCell<State>>) {
    let raw = stream.as_raw_ptr();
    loop {
        // SAFETY: called from the stream's own loop; the buffer is ours until it is queued back.
        unsafe {
            let buf = pw_sys::pw_stream_dequeue_buffer(raw);
            if buf.is_null() {
                return;
            }
            if let Err(e) = state.borrow_mut().frame((*buf).buffer) {
                println!("{{\"event\":\"error\",\"text\":{:?}}}", format!("frame: {e:#}"));
            }
            pw_sys::pw_stream_queue_buffer(raw, buf);
        }
    }
}

unsafe fn meta<T>(sb: *mut spa_sys::spa_buffer, ty: u32) -> Option<&'static mut T> {
    unsafe {
        let metas = std::slice::from_raw_parts((*sb).metas, (*sb).n_metas as usize);
        metas.iter().find(|m| m.type_ == ty && !m.data.is_null()).map(|m| &mut *(m.data as *mut T))
    }
}

impl State {
    fn format(&mut self, stream: &pw::stream::Stream, param: &Pod) {
        let mut info = VideoInfoRaw::new();
        if info.parse(param).is_err() || info.flags().contains(VideoFlags::MODIFIER_FIXATION_REQUIRED) {
            return; // Mutter fixates the modifier and sends the format again.
        }
        self.size = (info.size().width, info.size().height);
        self.modifier = info.modifier();
        self.formats += 1;
        let bytes = buffer_pods();
        if let Err(e) = stream.update_params(&mut pods(&bytes)) {
            log::error!("update_params: {e}");
        }
    }

    fn forget(&mut self, buf: *mut pw_sys::pw_buffer) {
        // SAFETY: PipeWire passes a live buffer that is about to go away.
        unsafe {
            let sb = (*buf).buffer;
            let datas = std::slice::from_raw_parts((*sb).datas, (*sb).n_datas as usize);
            for d in datas {
                if let Some(img) = self.images.remove(&(d.fd as RawFd)) {
                    self.gpu.borrow().destroy_image(img);
                }
                if d.type_ == spa_sys::SPA_DATA_SyncObj {
                    self.gpu.borrow_mut().forget_timeline(d.fd as RawFd);
                }
            }
        }
    }

    unsafe fn frame(&mut self, sb: *mut spa_sys::spa_buffer) -> Result<()> {
        let datas = unsafe { std::slice::from_raw_parts((*sb).datas, (*sb).n_datas as usize) };
        let corrupted = unsafe { meta::<spa_sys::spa_meta_header>(sb, spa_sys::SPA_META_Header) }
            .is_some_and(|h| h.flags & spa_sys::SPA_META_HEADER_FLAG_CORRUPTED != 0);
        if datas.is_empty() || corrupted || unsafe { (*datas[0].chunk).size } == 0 {
            return Ok(());
        }
        ensure!(datas[0].type_ == spa_sys::SPA_DATA_DmaBuf, "not a DMA-BUF");
        let (w, h) = self.size;
        let crop = unsafe { meta::<spa_sys::spa_meta_region>(sb, spa_sys::SPA_META_VideoCrop) };
        self.has_crop_meta = crop.is_some();
        let crop = crop
            .map(|m| m.region)
            .filter(|r| r.size.width > 0 && r.size.height > 0)
            .map_or((0, 0, w, h), |r| (r.position.x as u32, r.position.y as u32, r.size.width, r.size.height));
        self.crop = Some(crop);

        let planes: Vec<DmaBufPlane> = datas
            .iter()
            .filter(|d| d.type_ == spa_sys::SPA_DATA_DmaBuf)
            .map(|d| {
                let c = unsafe { &*d.chunk };
                DmaBufPlane { fd: d.fd as RawFd, offset: c.offset, stride: c.stride as u32 }
            })
            .collect();
        let key = planes[0].fd;
        let mut gpu = self.gpu.borrow_mut();
        if let std::collections::hash_map::Entry::Vacant(slot) = self.images.entry(key) {
            slot.insert(gpu.import_dmabuf(PixFmt::BGRx.vk(), w, h, self.modifier, &planes)?);
        }
        let syncobjs: Vec<RawFd> =
            datas.iter().filter(|d| d.type_ == spa_sys::SPA_DATA_SyncObj).map(|d| d.fd as RawFd).collect();
        let timeline = unsafe { meta::<spa_sys::spa_meta_sync_timeline>(sb, spa_sys::SPA_META_SyncTimeline) };
        let sync = match (timeline, syncobjs.as_slice()) {
            (Some(tl), &[acquire_fd, release_fd]) => {
                tl.flags &= !spa_sys::SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE;
                FrameSync::Explicit { acquire_fd, acquire_point: tl.acquire_point, release_fd, release_point: tl.release_point }
            }
            _ => FrameSync::Implicit { dmabuf_fd: key },
        };
        let shot = self.shot.take();
        let readback = shot.as_ref().map(|_| gpu.create_readback(w, h)).transpose()?;
        gpu.consume(&self.images[&key], sync, readback.as_ref())?;
        self.frames += 1;
        if std::mem::take(&mut self.first_frame) {
            let ms = self.added.elapsed().as_secs_f64() * 1e3;
            println!("{{\"event\":\"first-frame\",\"label\":{:?},\"ms\":{ms:.1}}}", self.label);
        }
        if let (Some(file), Some(rb)) = (shot, readback) {
            let bytes = gpu.read_back(&rb)?;
            gpu.destroy_readback(rb);
            let (cx, cy, cw, ch) = crop;
            ensure!(cx + cw <= w && cy + ch <= h, "crop {crop:?} outside {w}x{h}");
            let mut out = std::io::BufWriter::new(std::fs::File::create(&file)?);
            writeln!(out, "{cw} {ch} {cx} {cy} {w} {h}")?;
            for y in cy..cy + ch {
                let at = ((y * w + cx) * 4) as usize;
                out.write_all(&bytes[at..at + (cw * 4) as usize])?;
            }
            out.flush()?;
            println!("{{\"event\":\"shot\",\"label\":{:?}}}", self.label);
        }
        Ok(())
    }
}
