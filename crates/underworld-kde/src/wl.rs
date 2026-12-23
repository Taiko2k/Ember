//! KWin's Wayland side: the dashboard's virtual output and one stream per window (zkde_screencast),
//! VR's pointer and keyboard (org_kde_kwin_fake_input), and the outputs' places and scales
//! (kde_output_management_v2). KWin only offers these to a program whose installed desktop file
//! asks for them (tools/install-kde.sh).
//!
//! Requests go out from any thread; events arrive on a thread of their own as [`Event`]s.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{self, ExtIdleNotificationV1};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child};
use wayland_protocols_plasma::screencast::v1::client::zkde_screencast_stream_unstable_v1::{self, ZkdeScreencastStreamUnstableV1};
use wayland_protocols_plasma::screencast::v1::client::zkde_screencast_unstable_v1::{Pointer, ZkdeScreencastUnstableV1};

use output_management::kde_output_configuration_v2::{self, KdeOutputConfigurationV2};
use output_device::kde_output_device_mode_v2::{self, KdeOutputDeviceModeV2};
use output_device::kde_output_device_registry_v2::{self, KdeOutputDeviceRegistryV2};
use output_device::kde_output_device_v2::{self, KdeOutputDeviceV2};
use output_management::kde_output_management_v2::KdeOutputManagementV2;
use fake_input::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;

/// Bindings generated from the definitions in protocols/, which are newer than the crate's.
macro_rules! protocol {
    ($name:ident, $path:literal $(, $import:ident)?) => {
        #[allow(non_camel_case_types, non_upper_case_globals, clippy::all, dead_code, unused)]
        mod $name {
            use wayland_client;
            $(use super::$import::*;)?
            pub mod __interfaces {
                $(use super::super::$import::__interfaces::*;)?
                wayland_scanner::generate_interfaces!($path);
            }
            use self::__interfaces::*;
            wayland_scanner::generate_client_code!($path);
        }
    };
}
protocol!(fake_input, "./protocols/fake-input.xml");
protocol!(output_device, "./protocols/kde-output-device-v2.xml");
protocol!(output_management, "./protocols/kde-output-management-v2.xml", output_device);

/// The pause after which input counts as new.
pub const IDLE_MS: u32 = 250;

/// evdev button codes for the bridge's 1 left, 2 middle, 3 right.
const BUTTONS: [u32; 3] = [0x110, 0x112, 0x111];

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A stream's PipeWire node, by the id it was asked with.
    Stream { id: u64, node: u32 },
    /// The stream ended or never started.
    StreamEnded { id: u64, error: Option<String> },
    /// The outputs changed: read [`Kwin::outputs`].
    Outputs,
    /// KWin accepted (true) or refused the last output configuration.
    Configured(bool),
    /// Any input at all began after a pause, or paused for [`IDLE_MS`].
    Input(bool),
    /// The connection to KWin is gone.
    Gone,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub transform: i32,
    pub scale: f64,
    /// Physical px of the current mode.
    pub mode: (i32, i32),
    pub enabled: bool,
}

#[derive(Default)]
struct Outputs {
    devices: HashMap<ObjectId, (KdeOutputDeviceV2, Output)>,
    modes: HashMap<ObjectId, (i32, i32)>,
}

type Sink = Arc<dyn Fn(Event) + Send + Sync>;

struct State {
    tx: Sink,
    outputs: Arc<Mutex<Outputs>>,
}

pub struct Stream(ZkdeScreencastStreamUnstableV1);

pub struct Kwin {
    conn: Connection,
    qh: QueueHandle<State>,
    cast: ZkdeScreencastUnstableV1,
    input: OrgKdeKwinFakeInput,
    management: KdeOutputManagementV2,
    outputs: Arc<Mutex<Outputs>>,
}

impl Kwin {
    pub fn connect(tx: impl Fn(Event) + Send + Sync + 'static) -> Result<Self> {
        let conn = Connection::connect_to_env().context("no Wayland display")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let refused = "KWin does not offer it: is Underworld's desktop file installed (tools/install-kde.sh)?";
        let cast: ZkdeScreencastUnstableV1 = globals.bind(&qh, 2..=4, ()).map_err(|e| anyhow!("zkde_screencast: {e}. {refused}"))?;
        let input: OrgKdeKwinFakeInput = globals.bind(&qh, 4..=6, ()).map_err(|e| anyhow!("fake_input: {e}. {refused}"))?;
        input.authenticate("Underworld".into(), "Pointer and keyboard of the VR dashboard".into());
        let _: KdeOutputDeviceRegistryV2 = globals.bind(&qh, 21..=26, ()).map_err(|e| anyhow!("KWin's output list: {e}. Underworld needs Plasma 6.8 or newer"))?;
        let management = globals.bind(&qh, 12..=22, ()).map_err(|e| anyhow!("KWin's output management: {e}. {refused}"))?;
        // Tells the desk's own input apart from VR's. Without it, only the mouse is noticed.
        if let (Ok(seat), Ok(idle)) = (globals.bind::<WlSeat, _, _>(&qh, 1..=1, ()), globals.bind::<ExtIdleNotifierV1, _, _>(&qh, 1..=2, ())) {
            if idle.version() >= 2 {
                idle.get_input_idle_notification(IDLE_MS, &seat, &qh, ());
            } else {
                idle.get_idle_notification(IDLE_MS, &seat, &qh, ());
            }
        }
        let outputs = Arc::<Mutex<Outputs>>::default();
        let tx: Sink = Arc::new(tx);
        let mut state = State { tx: tx.clone(), outputs: outputs.clone() };
        queue.roundtrip(&mut state)?;
        queue.roundtrip(&mut state)?;
        std::thread::Builder::new().name("wayland".into()).spawn(move || {
            let error = loop {
                if let Err(e) = queue.blocking_dispatch(&mut state) {
                    break e;
                }
            };
            log::warn!("connection to KWin ended: {error}");
            tx(Event::Gone);
        })?;
        Ok(Self { conn, qh, cast, input, management, outputs })
    }

    fn flush(&self) {
        if let Err(e) = self.conn.flush() {
            log::warn!("sending to KWin: {e}");
        }
    }

    // ---- streams

    /// A new output of `width`x`height` logical px at `scale`, and its stream. It exists until
    /// the stream is closed or this process ends.
    pub fn virtual_output(&self, id: u64, name: &str, width: i32, height: i32, scale: f64) -> Stream {
        let s = self.cast.stream_virtual_output(name.into(), width, height, scale, Pointer::Hidden.into(), &self.qh, id);
        self.flush();
        Stream(s)
    }

    /// A stream of one window, by KWin's internal id (a UUID).
    pub fn window(&self, id: u64, uuid: &str) -> Stream {
        let s = self.cast.stream_window(uuid.into(), Pointer::Hidden.into(), &self.qh, id);
        self.flush();
        Stream(s)
    }

    pub fn close(&self, stream: Stream) {
        stream.0.close();
        self.flush();
    }

    // ---- input

    /// Moves the pointer to a position in the workspace, logical px.
    pub fn motion(&self, x: f64, y: f64) {
        self.input.pointer_motion_absolute(x, y);
        self.flush();
    }

    pub fn button(&self, button: u32, pressed: bool) {
        let Some(&code) = button.checked_sub(1).and_then(|i| BUTTONS.get(i as usize)) else { return };
        self.input.button(code, pressed.into());
        self.flush();
    }

    /// Continuous scroll, positive `dy` = down.
    pub fn scroll(&self, dx: f64, dy: f64) {
        for (axis, value) in [(0, dy), (1, dx)] {
            if value != 0.0 {
                self.input.axis(axis, value);
            }
        }
        self.flush();
    }

    /// By evdev key code, read with the desktop's own keymap.
    pub fn key(&self, code: u32, pressed: bool) {
        self.input.keyboard_key(code, pressed.into());
        self.flush();
    }

    /// Whether [`Kwin::keysym`] works (KWin's fake-input version 6).
    pub fn has_keysyms(&self) -> bool {
        self.input.version() >= 6
    }

    pub fn keysym(&self, keysym: u32, pressed: bool) {
        if self.has_keysyms() {
            self.input.keyboard_keysym(keysym, pressed.into());
            self.flush();
        }
    }

    // ---- outputs

    pub fn outputs(&self) -> Vec<Output> {
        let mut all: Vec<_> = self.outputs.lock().unwrap().devices.values().map(|(_, o)| o.clone()).collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    /// Puts outputs, by name, at a position, rotation and scale in one step.
    pub fn configure(&self, wanted: &[Output]) {
        let config = self.management.create_configuration(&self.qh, ());
        let known = self.outputs.lock().unwrap();
        for w in wanted {
            if let Some((device, _)) = known.devices.values().find(|(_, o)| o.name == w.name) {
                config.position(device, w.x, w.y);
                config.scale(device, w.scale);
                config.transform(device, w.transform);
            }
        }
        drop(known);
        config.apply();
        self.flush();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<KdeOutputDeviceRegistryV2, ()> for State {
    fn event(state: &mut Self, _: &KdeOutputDeviceRegistryV2, event: kde_output_device_registry_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let kde_output_device_registry_v2::Event::Output { output } = event {
            state.outputs.lock().unwrap().devices.insert(output.id(), (output, Output::default()));
        }
    }

    event_created_child!(State, KdeOutputDeviceRegistryV2, [
        kde_output_device_registry_v2::EVT_OUTPUT_OPCODE => (KdeOutputDeviceV2, ()),
    ]);
}

impl Dispatch<KdeOutputDeviceV2, ()> for State {
    fn event(state: &mut Self, device: &KdeOutputDeviceV2, event: kde_output_device_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use kde_output_device_v2::Event as E;
        let mut all = state.outputs.lock().unwrap();
        let Outputs { devices, modes } = &mut *all;
        let Some((_, o)) = devices.get_mut(&device.id()) else { return };
        match event {
            E::Geometry { x, y, transform, .. } => (o.x, o.y, o.transform) = (x, y, transform),
            E::CurrentMode { mode } => o.mode = modes.get(&mode.id()).copied().unwrap_or(o.mode),
            E::Scale { factor } => o.scale = factor,
            E::Enabled { enabled } => o.enabled = enabled != 0,
            E::Name { name } => o.name = name,
            E::Removed => {
                devices.remove(&device.id());
                device.release();
                (state.tx)(Event::Outputs);
            }
            E::Done => {
                (state.tx)(Event::Outputs);
            }
            _ => {}
        }
    }

    event_created_child!(State, KdeOutputDeviceV2, [
        kde_output_device_v2::EVT_MODE_OPCODE => (KdeOutputDeviceModeV2, ()),
    ]);
}

impl Dispatch<KdeOutputDeviceModeV2, ()> for State {
    fn event(state: &mut Self, mode: &KdeOutputDeviceModeV2, event: kde_output_device_mode_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let modes = &mut state.outputs.lock().unwrap().modes;
        match event {
            kde_output_device_mode_v2::Event::Size { width, height } => drop(modes.insert(mode.id(), (width, height))),
            kde_output_device_mode_v2::Event::Removed => {
                modes.remove(&mode.id());
                if mode.version() >= 26 {
                    mode.release();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<KdeOutputConfigurationV2, ()> for State {
    fn event(state: &mut Self, config: &KdeOutputConfigurationV2, event: kde_output_configuration_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let ok = match event {
            kde_output_configuration_v2::Event::Applied => true,
            kde_output_configuration_v2::Event::Failed => false,
            kde_output_configuration_v2::Event::FailureReason { reason } => {
                log::warn!("KWin refused the output layout: {reason}");
                return;
            }
        };
        config.destroy();
        (state.tx)(Event::Configured(ok));
    }
}

impl Dispatch<ZkdeScreencastStreamUnstableV1, u64> for State {
    fn event(state: &mut Self, _: &ZkdeScreencastStreamUnstableV1, event: zkde_screencast_stream_unstable_v1::Event, &id: &u64, _: &Connection, _: &QueueHandle<Self>) {
        use zkde_screencast_stream_unstable_v1::Event as E;
        (state.tx)(match event {
            E::Created { node } => Event::Stream { id, node },
            E::Failed { error } => Event::StreamEnded { id, error: Some(error) },
            E::Closed => Event::StreamEnded { id, error: None },
            _ => return,
        });
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for State {
    fn event(state: &mut Self, _: &ExtIdleNotificationV1, event: ext_idle_notification_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        (state.tx)(Event::Input(matches!(event, ext_idle_notification_v1::Event::Resumed)));
    }
}

delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ignore ExtIdleNotifierV1);
delegate_noop!(State: ignore ZkdeScreencastUnstableV1);
delegate_noop!(State: ignore OrgKdeKwinFakeInput);
delegate_noop!(State: ignore KdeOutputManagementV2);
