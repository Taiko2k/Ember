use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_data_source::{self, WlDataSource};
use wayland_client::protocol::wl_pointer::{self, ButtonState, WlPointer};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_registry, wl_shm, wl_shm::WlShm};
use wayland_client::protocol::{wl_shm_pool::WlShmPool, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};

use crate::{APP_ID, Action, Event, portal, uris};

const URI_LIST: &str = "text/uri-list";
/// The window's size, unless the compositor wants another.
const SIZE: (i32, i32) = (240, 160);
/// Longest wait for an app to hand over the list, and the longest list.
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const READ_MAX: usize = 4 << 20;
/// Longest wait for the compositor to answer.
const SYNC: Duration = Duration::from_millis(500);

type Sink = Arc<dyn Fn(Event) + Send + Sync>;

/// A drag from an app. The list arrives on a thread of its own, before or after the drop.
struct Incoming {
    offer: WlDataOffer,
    mimes: Vec<String>,
    action: bool,
    dropped: bool,
    files: Option<Vec<PathBuf>>,
}

impl Incoming {
    fn mime(&self) -> Option<&'static str> {
        [URI_LIST, portal::MIME].into_iter().find(|m| self.mimes.iter().any(|o| o == m))
    }

    /// Tells the app that its files arrived. A protocol error unless a copy was agreed on.
    fn finish(&self) {
        if self.action && self.files.as_ref().is_some_and(|f| !f.is_empty()) {
            self.offer.finish();
        }
        self.offer.destroy();
    }
}

type Shared = Arc<Mutex<Option<Incoming>>>;

#[derive(Default)]
struct Outgoing {
    /// The files the next press on the window drags out.
    armed: Option<(Vec<PathBuf>, Action)>,
    /// Our own drag, with the files it carries.
    source: Option<(WlDataSource, Arc<Vec<PathBuf>>)>,
    /// The pointer is on the window; and how often it was felt there.
    over: bool,
    felt: u64,
    /// The compositor's answers to [`Pad::cancel`].
    synced: u64,
}

struct Window {
    surface: WlSurface,
    xdg: XdgSurface,
    top: XdgToplevel,
}

struct Globals {
    compositor: WlCompositor,
    shm: WlShm,
    wm: XdgWmBase,
    manager: WlDataDeviceManager,
}

struct State {
    tx: Sink,
    g: Arc<Globals>,
    conn: Connection,
    pointer: Option<WlPointer>,
    device: WlDataDevice,
    /// Offers not yet known to be a drag (the clipboard makes them, too).
    offers: Vec<Incoming>,
    incoming: Shared,
    out: Arc<Mutex<Outgoing>>,
    window: Arc<Mutex<Option<Window>>>,
    size: (i32, i32),
}

/// Handle for the frame loop: every call returns at once.
pub struct Dnd {
    conn: Connection,
    qh: QueueHandle<State>,
    g: Arc<Globals>,
    out: Arc<Mutex<Outgoing>>,
    window: Arc<Mutex<Option<Window>>>,
    tx: Sink,
}

/// For whoever moves the pointer: the bridge's calls and this connection are two ways to the
/// compositor, and what is asked on one may not have been done yet when the other goes on. Waits
/// for the compositor.
#[derive(Clone)]
pub struct Pad {
    conn: Connection,
    qh: QueueHandle<State>,
    out: Arc<Mutex<Outgoing>>,
    tx: Sink,
}

impl Pad {
    /// Counts the pointer's movements on the window.
    pub fn felt(&self) -> u64 {
        self.out.lock().unwrap().felt
    }

    /// The pointer is on the window, and has moved there since `before`.
    pub fn feels(&self, before: u64, wait: Duration) -> bool {
        let end = Instant::now() + wait;
        loop {
            let o = self.out.lock().unwrap();
            if o.over && o.felt != before {
                return true;
            }
            drop(o);
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Ends our own drag without a drop, wherever the pointer is: a drag without a source has
    /// nothing to give. The compositor knows when this returns.
    pub fn cancel(&self) {
        let mut o = self.out.lock().unwrap();
        o.armed = None;
        let Some((source, _)) = o.source.take() else { return };
        source.destroy();
        (self.tx)(Event::Ended { dropped: false });
        let before = o.synced;
        drop(o);
        // Not `Connection::roundtrip`: the thread that reads the events may take the answer from it,
        // and then it waits for whatever comes next, with the button still down.
        self.conn.display().sync(&self.qh, ());
        if let Err(e) = self.conn.flush() {
            return log::warn!("[dnd] {e}");
        }
        let end = Instant::now() + SYNC;
        while self.out.lock().unwrap().synced == before {
            if Instant::now() > end {
                return log::warn!("[dnd] the compositor did not answer in time");
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Dnd {
    pub fn pad(&self) -> Pad {
        Pad { conn: self.conn.clone(), qh: self.qh.clone(), out: self.out.clone(), tx: self.tx.clone() }
    }

    pub fn connect(tx: impl Fn(Event) + Send + Sync + 'static) -> Result<Self> {
        let conn = Connection::connect_to_env().context("no Wayland display")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let g = Arc::new(Globals {
            compositor: globals.bind(&qh, 1..=4, ())?,
            shm: globals.bind(&qh, 1..=1, ())?,
            wm: globals.bind(&qh, 1..=2, ())?,
            manager: globals.bind(&qh, 3..=3, ()).map_err(|e| anyhow!("wl_data_device_manager: {e}"))?,
        });
        let seat: WlSeat = globals.bind(&qh, 1..=5, ())?;
        let device = g.manager.get_data_device(&seat, &qh, ());
        let (out, window) = (Arc::<Mutex<Outgoing>>::default(), Arc::<Mutex<Option<Window>>>::default());
        let tx: Sink = Arc::new(tx);
        let ended = tx.clone();
        let mut state = State {
            tx: tx.clone(),
            g: g.clone(),
            conn: conn.clone(),
            pointer: None,
            device,
            offers: vec![],
            incoming: Shared::default(),
            out: out.clone(),
            window: window.clone(),
            size: SIZE,
        };
        queue.roundtrip(&mut state)?;
        std::thread::Builder::new().name("dnd".into()).spawn(move || {
            let error = loop {
                if let Err(e) = queue.blocking_dispatch(&mut state) {
                    break e;
                }
            };
            log::warn!("[dnd] connection ended: {error}");
            tx(Event::Gone);
        })?;
        Ok(Self { conn, qh, g, out, window, tx: ended })
    }

    fn flush(&self) {
        if let Err(e) = self.conn.flush() {
            log::warn!("[dnd] {e}");
        }
    }

    /// The window exists only while the dashboard is open, so that it never lies on the desk.
    pub fn show(&self, on: bool) {
        let mut window = self.window.lock().unwrap();
        if on == window.is_some() {
            return;
        }
        if let Some(w) = window.take() {
            w.top.destroy();
            w.xdg.destroy();
            w.surface.destroy();
        } else {
            let surface = self.g.compositor.create_surface(&self.qh, ());
            let xdg = self.g.wm.get_xdg_surface(&surface, &self.qh, ());
            let top = xdg.get_toplevel(&self.qh, ());
            top.set_app_id(APP_ID.into());
            top.set_title("Halcyon".into());
            surface.commit();
            *window = Some(Window { surface, xdg, top });
        }
        drop(window);
        self.flush();
    }

    /// The next press on the window drags these files out.
    pub fn arm(&self, files: Vec<PathBuf>, action: Action) {
        self.out.lock().unwrap().armed = (!files.is_empty()).then_some((files, action));
    }

    /// It does not, after all.
    pub fn disarm(&self) {
        self.out.lock().unwrap().armed = None;
    }
}

impl State {
    fn attach(&self, surface: &WlSurface, qh: &QueueHandle<Self>) -> Result<()> {
        let (w, h) = self.size;
        let bytes = w * h * 4;
        // SAFETY: a new fd that nothing else owns.
        let fd = unsafe {
            let fd = libc::memfd_create(c"halcyon-dnd".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 {
                bail!("memfd: {}", std::io::Error::last_os_error());
            }
            OwnedFd::from_raw_fd(fd)
        };
        let file = File::from(fd);
        // All zero: transparent.
        file.set_len(bytes as u64)?;
        let pool = self.g.shm.create_pool(file.as_fd(), bytes, qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, qh, ());
        pool.destroy();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, w, h);
        surface.commit();
        Ok(())
    }

    fn entered(&mut self, offer: WlDataOffer, serial: u32) {
        let Some(at) = self.offers.iter().position(|o| o.offer == offer) else { return };
        let drag = self.offers.remove(at);
        // Our own drag, still over its start: releasing here must drop nothing.
        if self.out.lock().unwrap().source.is_some() {
            drag.offer.accept(serial, None);
            *self.incoming.lock().unwrap() = None;
            drag.offer.destroy();
            return;
        }
        let mime = drag.mime();
        drag.offer.accept(serial, mime.map(String::from));
        let Some(mime) = mime else {
            drag.offer.set_actions(DndAction::None, DndAction::None);
            *self.incoming.lock().unwrap() = Some(drag);
            return (self.tx)(Event::Entered { files: false });
        };
        drag.offer.set_actions(DndAction::Copy, DndAction::Copy);
        let id = drag.offer.id();
        let read = receive(&drag.offer, mime);
        *self.incoming.lock().unwrap() = Some(drag);
        (self.tx)(Event::Entered { files: true });
        let (tx, incoming, conn) = (self.tx.clone(), self.incoming.clone(), self.conn.clone());
        let _ = self.conn.flush();
        let _ = std::thread::Builder::new().name("dnd-read".into()).spawn(move || {
            let files = read.and_then(|f| files_of(mime, f)).unwrap_or_else(|e| {
                log::warn!("[dnd] reading the dragged files: {e:#}");
                vec![]
            });
            let mut now = incoming.lock().unwrap();
            // The drag may have left and another one come in the meantime.
            let Some(drag) = now.as_mut().filter(|d| d.offer.id() == id) else { return };
            drag.files = Some(files.clone());
            if drag.dropped {
                drag.finish();
                *now = None;
                let _ = conn.flush();
                drop(now);
                tx(Event::Dropped(files));
            } else {
                drop(now);
                tx(Event::Offered(files));
            }
        });
    }

    fn start(&mut self, serial: u32, qh: &QueueHandle<Self>) {
        let mut out = self.out.lock().unwrap();
        let Some((files, action)) = out.armed.take() else { return };
        let window = self.window.lock().unwrap();
        let Some(w) = window.as_ref() else { return };
        let source = self.g.manager.create_data_source(qh, ());
        for mime in [URI_LIST, portal::MIME] {
            source.offer(mime.into());
        }
        source.set_actions(match action {
            Action::Copy => DndAction::Copy,
            Action::Move => DndAction::Move,
        });
        self.device.start_drag(Some(&source), &w.surface, None, serial);
        out.source = Some((source, Arc::new(files)));
        (self.tx)(Event::Started);
    }

    fn ended(&mut self, source: &WlDataSource, dropped: bool) {
        let mut out = self.out.lock().unwrap();
        // Else it was cancelled, and is gone.
        if out.source.as_ref().is_some_and(|(s, _)| s == source) {
            out.source = None;
            (self.tx)(Event::Ended { dropped });
            source.destroy();
        }
    }
}

fn receive(offer: &WlDataOffer, mime: &str) -> Result<File> {
    let mut fds = [0; 2];
    // SAFETY: pipe2 fills in two new fds.
    let (r, w) = unsafe {
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            bail!("pipe: {}", std::io::Error::last_os_error());
        }
        (File::from(OwnedFd::from_raw_fd(fds[0])), OwnedFd::from_raw_fd(fds[1]))
    };
    offer.receive(mime.into(), w.as_fd());
    Ok(r)
}

fn files_of(mime: &str, mut pipe: File) -> Result<Vec<PathBuf>> {
    use std::os::fd::AsRawFd;
    let (mut data, mut buf) = (Vec::new(), [0u8; 4096]);
    let end = Instant::now() + READ_TIMEOUT;
    loop {
        let left = end.saturating_duration_since(Instant::now()).as_millis() as i32;
        let mut poll = libc::pollfd { fd: pipe.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd.
        if left == 0 || unsafe { libc::poll(&mut poll, 1, left) } <= 0 {
            bail!("the app did not hand over the list in time");
        }
        match pipe.read(&mut buf)? {
            0 => break,
            n if data.len() + n > READ_MAX => bail!("the list is too long"),
            n => data.extend_from_slice(&buf[..n]),
        }
    }
    if mime == URI_LIST {
        return Ok(uris::parse(&data));
    }
    let key = String::from_utf8(data)?;
    portal::retrieve(key.trim_end_matches('\0').trim())
}

fn send(mime: String, fd: OwnedFd, files: Arc<Vec<PathBuf>>) {
    let _ = std::thread::Builder::new().name("dnd-send".into()).spawn(move || {
        let mut pipe = File::from(fd);
        let r = if mime == URI_LIST {
            pipe.write_all(uris::list(&files).as_bytes()).map_err(Into::into)
        } else {
            (|| {
                let conn = zbus::blocking::Connection::session()?;
                pipe.write_all(portal::offer(&conn, &files)?.as_bytes())?;
                drop(pipe);
                // The portal forgets the transfer when its owner leaves the bus.
                std::thread::sleep(Duration::from_secs(60));
                Ok(())
            })()
        };
        if let Err(e) = r {
            let e: anyhow::Error = e;
            log::warn!("[dnd] handing over {mime}: {e:#}");
        }
    });
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(s: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use wl_data_device::Event as E;
        match event {
            E::DataOffer { id } => s.offers.push(Incoming { offer: id, mimes: vec![], action: false, dropped: false, files: None }),
            E::Enter { serial, id: Some(offer), .. } => s.entered(offer, serial),
            E::Leave => {
                let mut now = s.incoming.lock().unwrap();
                // After a drop, too: that one is finished by whoever reads the list.
                if now.as_ref().is_some_and(|d| !d.dropped) {
                    now.take().unwrap().offer.destroy();
                    drop(now);
                    (s.tx)(Event::Left);
                }
            }
            E::Drop => {
                let mut now = s.incoming.lock().unwrap();
                let Some(drag) = now.as_mut() else { return };
                drag.dropped = true;
                let files = if drag.mime().is_none() { Some(vec![]) } else { drag.files.clone() };
                if let Some(files) = files {
                    now.take().unwrap().finish();
                    drop(now);
                    (s.tx)(Event::Dropped(files));
                }
            }
            // The clipboard is none of our business.
            E::Selection { id } => {
                if let Some(at) = id.and_then(|id| s.offers.iter().position(|o| o.offer == id)) {
                    s.offers.remove(at).offer.destroy();
                }
            }
            _ => {}
        }
    }
    event_created_child!(State, WlDataDevice, [wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ())]);
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(s: &mut Self, offer: &WlDataOffer, event: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => {
                if let Some(o) = s.offers.iter_mut().find(|o| o.offer == *offer) {
                    o.mimes.push(mime_type);
                }
            }
            wl_data_offer::Event::Action { dnd_action } => {
                if let Some(d) = s.incoming.lock().unwrap().as_mut().filter(|d| d.offer == *offer) {
                    d.action = matches!(dnd_action, WEnum::Value(a) if a == DndAction::Copy);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataSource, ()> for State {
    fn event(s: &mut Self, source: &WlDataSource, event: wl_data_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                let files = s.out.lock().unwrap().source.as_ref().filter(|(o, _)| o == source).map(|s| s.1.clone());
                if let Some(files) = files {
                    send(mime_type, fd, files);
                }
            }
            wl_data_source::Event::Cancelled => s.ended(source, false),
            wl_data_source::Event::DndFinished => s.ended(source, true),
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(s: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Button { serial, state: WEnum::Value(ButtonState::Pressed), .. } => s.start(serial, qh),
            wl_pointer::Event::Enter { .. } | wl_pointer::Event::Motion { .. } => {
                let mut out = s.out.lock().unwrap();
                (out.over, out.felt) = (true, out.felt + 1);
            }
            wl_pointer::Event::Leave { .. } => s.out.lock().unwrap().over = false,
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(s: &mut Self, _: &WlCallback, _: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        s.out.lock().unwrap().synced += 1;
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(s: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = event {
            if c.contains(Capability::Pointer) && s.pointer.is_none() {
                s.pointer = Some(seat.get_pointer(qh, ()));
            } else if !c.contains(Capability::Pointer)
                && let Some(p) = s.pointer.take()
                && p.version() >= 3
            {
                p.release();
            }
        }
    }
}

impl Dispatch<XdgSurface, ()> for State {
    fn event(s: &mut Self, xdg: &XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            let window = s.window.lock().unwrap();
            if let Some(w) = window.as_ref().filter(|w| w.xdg == *xdg)
                && let Err(e) = s.attach(&w.surface, qh)
            {
                log::warn!("[dnd] {e:#}");
            }
        }
    }
}

impl Dispatch<XdgToplevel, ()> for State {
    fn event(s: &mut Self, _: &XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            s.size = if width > 0 && height > 0 { (width, height) } else { SIZE };
        }
    }
}

impl Dispatch<XdgWmBase, ()> for State {
    fn event(_: &mut Self, wm: &XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<WlBuffer, ()> for State {
    fn event(_: &mut Self, buffer: &WlBuffer, _: wayland_client::protocol::wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // The only event: the compositor is done with it.
        buffer.destroy();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: WlDataDeviceManager);
