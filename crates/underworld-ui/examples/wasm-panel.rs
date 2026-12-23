//! Small core-Wasm module exercising shaping, flexbox, retained input and the postcard ABI.

use underworld_proto::guest::Module;
use underworld_proto::{
    Button, Event, Init, ModuleInfo, Output, PanelDesc, PanelId, PanelUpdate, Placement,
    PointerKind, Pose, StateEnvelope, Topic, Update, abi,
};
use underworld_ui::{Div, Fonts, Id, PanelSize, Theme, Ui};

const PANEL: PanelId = PanelId(1);
const STATE_VERSION: u32 = 1;

struct Sample {
    ui: Ui,
    switch: Id,
    label: Id,
    fresh: bool,
}

impl Module for Sample {
    fn init(_: &Init) -> (Self, ModuleInfo) {
        let mut ui = Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit);
        let root = ui.root();
        let row = ui.add(
            root,
            Div::new()
                .pad(ui.dim("space.lg"))
                .gap(ui.dim("space.md"))
                .radius(ui.dim("radius.lg"))
                .fill(ui.fill("panel_flat")),
        );
        let switch = ui.switch(row, false);
        let label = ui.label(row, "Microphone off", "body");
        let info = ModuleInfo {
            name: "Underworld UI sample".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            state_version: STATE_VERSION,
            subscriptions: vec![Topic::Frames],
            ..Default::default()
        };
        (
            Self {
                ui,
                switch,
                label,
                fresh: true,
            },
            info,
        )
    }

    fn update(&mut self, update: &Update) -> Option<Output> {
        for event in &update.events {
            let Event::Pointer {
                panel: PANEL,
                x,
                y,
                kind,
                ..
            } = event
            else {
                continue;
            };
            match kind {
                PointerKind::Enter | PointerKind::Move => {
                    self.ui.pointer_move(*x, *y);
                }
                PointerKind::Leave => {
                    self.ui.pointer_leave();
                }
                PointerKind::Down(Button::Primary) => {
                    self.ui.pointer_move(*x, *y);
                    self.ui.pointer_down();
                }
                PointerKind::Up(Button::Primary) => {
                    self.ui.pointer_move(*x, *y);
                    self.ui.pointer_up();
                }
                PointerKind::Scroll { dy, .. } => {
                    self.ui.scroll(*dy);
                }
                _ => {}
            }
        }
        self.update_label();
        self.ui.advance_motion(update.dt_ms);
        let changed = self.ui.update().cloned();
        let panel = if self.fresh {
            let display = self.ui.current()?.clone();
            self.fresh = false;
            PanelUpdate::Set {
                id: PANEL,
                desc: PanelDesc {
                    width_m: 0.30,
                    placement: Placement::Anchor(Pose {
                        pos: [0.0, 0.3, 0.0],
                        rot: [0.0, 0.0, 0.0, 1.0],
                    }),
                    display,
                    interactive: true,
                    accepts: Vec::new(),
                },
            }
        } else {
            PanelUpdate::Display {
                id: PANEL,
                display: changed?,
            }
        };
        Some(Output {
            panels: vec![panel],
            ..Default::default()
        })
    }

    fn save(&self) -> StateEnvelope {
        StateEnvelope {
            version: STATE_VERSION,
            body: vec![u8::from(self.ui.switch_value(self.switch))],
        }
    }

    fn restore(&mut self, state: StateEnvelope) -> Result<(), i32> {
        if state.version != STATE_VERSION {
            return Err(abi::RESTORE_UNSUPPORTED_VERSION);
        }
        let value = match state.body.as_slice() {
            [0] => false,
            [1] => true,
            _ => return Err(abi::RESTORE_BAD_BYTES),
        };
        self.ui.set_switch(self.switch, value);
        self.fresh = true;
        Ok(())
    }
}

impl Sample {
    fn update_label(&mut self) {
        let text = if self.ui.switch_value(self.switch) {
            "Microphone on"
        } else {
            "Microphone off"
        };
        self.ui.set_text(self.label, text);
    }
}

underworld_proto::export_module!(Sample);
