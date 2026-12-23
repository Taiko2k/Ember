//! Example module: one card-like panel (0.30 m wide) above the left part of the dashboard.
//! A click (trigger / A / X on the panel) cycles its colour and counts; the count survives
//! reloads (state handover).
//!
//! Debug hooks for the host's tests (pointer presses at special panel coordinates):
//! - x < 0: spin forever (the host's epoch CPU limit must stop it).

use serde::{Deserialize, Serialize};
use underworld_proto::display::{DisplayList, Fill, Primitive, Radii, Rect, Rgba};
use underworld_proto::guest::{LOG_INFO, Module, log_string};
use underworld_proto::{
    Event, Init, ModuleInfo, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, StateEnvelope, Topic, Update, abi,
};

const STATE_VERSION: u32 = 1;
const PANEL: PanelId = PanelId(1);
const SIZE: [f32; 2] = [480.0, 270.0];

/// Card colours (graphite, amber, teal, violet).
const COLORS: [[u8; 4]; 4] = [[0x2b, 0x2d, 0x31, 0xf0], [0xff, 0xb8, 0x6b, 0xf0], [0x2f, 0x7f, 0x7a, 0xf0], [0x6a, 0x4c, 0x93, 0xf0]];

#[derive(Serialize, Deserialize, Default)]
struct StateV1 {
    clicks: u64,
}

struct Hello {
    st: StateV1,
    /// Transient: everything must be (re)sent on the next update.
    dirty: bool,
}

impl Hello {
    fn display(&self) -> DisplayList {
        let mut l = DisplayList::new(SIZE, 2.0);
        let c = COLORS[(self.st.clicks % COLORS.len() as u64) as usize];
        l.prims.push(Primitive::Rect {
            rect: Rect::new(0.0, 0.0, SIZE[0], SIZE[1]),
            radii: Radii::all(18.0),
            fill: Fill::Solid(Rgba(c)),
            border: None,
            shadow: None,
        });
        l
    }

    fn panel(&self) -> PanelUpdate {
        PanelUpdate::Set {
            id: PANEL,
            desc: PanelDesc {
                width_m: 0.30,
                // Above the left part of the main area, slightly in front of it.
                placement: Placement::Anchor(Pose { pos: [-0.55, 0.62, 0.02], rot: [0.0, 0.0, 0.0, 1.0] }),
                display: self.display(),
                interactive: true,
                accepts: Vec::new(),
            },
        }
    }
}

impl Module for Hello {
    fn init(init: &Init) -> (Self, ModuleInfo) {
        log_string(LOG_INFO, format!("hello: init as {:?} ({})", init.module, init.name));
        let info = ModuleInfo {
            name: "hello".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            state_version: STATE_VERSION,
            subscriptions: vec![Topic::Overlay],
            capabilities: Vec::new(),
        };
        (Hello { st: StateV1::default(), dirty: true }, info)
    }

    fn update(&mut self, u: &Update) -> Option<Output> {
        for ev in &u.events {
            if let Event::Pointer { panel: PANEL, kind: PointerKind::Down(_), x, .. } = ev {
                #[cfg(feature = "panic-on-click")]
                panic!("deliberate panic (feature panic-on-click)");
                if *x < 0.0 {
                    // Runaway loop: never returns. The host's epoch deadline traps it.
                    let mut n = 0u64;
                    loop {
                        n = std::hint::black_box(n.wrapping_add(1));
                    }
                }
                self.st.clicks += 1;
                self.dirty = true;
                log_string(LOG_INFO, format!("hello: click #{}", self.st.clicks));
            }
        }
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        Some(Output { panels: vec![self.panel()], ..Default::default() })
    }

    fn save(&self) -> StateEnvelope {
        StateEnvelope { version: STATE_VERSION, body: underworld_proto::encode(&self.st).unwrap_or_default() }
    }

    fn restore(&mut self, s: StateEnvelope) -> Result<(), i32> {
        if cfg!(feature = "bad-restore") {
            return Err(abi::RESTORE_REJECTED);
        }
        match s.version {
            1 => self.st = underworld_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?,
            _ => return Err(abi::RESTORE_UNSUPPORTED_VERSION),
        }
        self.dirty = true;
        Ok(())
    }
}

underworld_proto::export_module!(Hello);
