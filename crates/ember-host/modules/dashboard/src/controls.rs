use serde::{Deserialize, Serialize};
use ember_layout::WindowMode;
use ember_layout::interact::quantize_window_scale;
use ember_layout::spec::{WINDOW_SCALE_DEFAULT, WINDOW_SCALE_MAX, WINDOW_SCALE_MIN, WINDOW_SCALE_STEP};
use ember_proto::display::{Fill, GlassParams};
use ember_ui::{AlignItemsReexport as Align, Div, Id, Ui};

pub const SCALE_KEY: &str = "ember_window_scale";
const SAVE_DELAY_NS: u64 = 1_000_000_000;

pub const MODES: [WindowMode; 3] = [WindowMode::Multiple, WindowMode::Split, WindowMode::Single];

pub fn mode_label(mode: WindowMode) -> &'static str {
    match mode {
        WindowMode::Single => "Single",
        WindowMode::Split => "Split",
        WindowMode::Multiple => "Multiple",
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Scale {
    pub value: f32,
    submitted: f32,
    save_at: Option<u64>,
    edited: bool,
}

impl Default for Scale {
    fn default() -> Self {
        Self {
            value: WINDOW_SCALE_DEFAULT,
            submitted: WINDOW_SCALE_DEFAULT,
            save_at: None,
            edited: false,
        }
    }
}

impl Scale {
    pub fn load(&mut self, body: &str) -> bool {
        let Ok(value) = serde_json::from_str::<f32>(body) else { return false };
        if self.edited || !value.is_finite() {
            return false;
        }
        let value = quantize_window_scale(value);
        self.submitted = value;
        self.change(value)
    }

    pub fn change(&mut self, value: f32) -> bool {
        let value = quantize_window_scale(value);
        if value == self.value {
            return false;
        }
        self.value = value;
        true
    }

    pub fn release(&mut self, now: u64) {
        self.save_at = (self.value != self.submitted).then(|| now.saturating_add(SAVE_DELAY_NS));
    }

    pub fn drag(&mut self, value: f32) -> bool {
        let changed = self.change(value);
        self.edited |= changed;
        changed
    }

    pub fn save_due(&mut self, now: u64) -> bool {
        if self.save_at.is_some_and(|deadline| now >= deadline) {
            self.save_at = None;
            self.submitted = self.value;
            return true;
        }
        false
    }

    pub fn readout(&self) -> String {
        format!("{:.2}×", self.value)
    }
}

pub fn add_modes(ui: &mut Ui, row: Id, glass: GlassParams, height: f32) -> [(Id, Id); 3] {
    let width = ui.dim("window_mode.w");
    let pad = ui.dim("window_mode.pad");
    let gap = ui.dim("window_mode.gap");
    let rim = ui.dim("radius.pill");
    let mut glass = glass;
    glass.radii = ember_proto::display::Radii::all(rim);
    let capsule = ui.add(
        row,
        Div::new()
            .col()
            .size(width, height)
            .pad_xy(0.0, pad)
            .margin_ltrb(0.0, 0.0, gap, 0.0)
            .glass(glass),
    );
    MODES.map(|mode| {
        let button = ui.button(capsule, Div::new().size(width, ui.dim("window_mode.button_h")).radius(rim));
        let glow_size = ui.dim("window_mode.glow");
        let glow_left = (width - glow_size) * 0.5;
        let glow = ui.add(
            button,
            Div::new().abs(Some(glow_left), Some(0.0), None, None).size(glow_size, glow_size).radius(rim),
        );
        let pane_gap = ui.dim("window_mode.pane_gap");
        let panes = ui.add(button, Div::new().row().items(Align::CENTER).gap(pane_gap));
        let n = mode.as_u32();
        let w = (ui.dim("window_mode.panes_w") - (n - 1) as f32 * pane_gap) / n as f32;
        let color = ui.color("window_mode_pane");
        for _ in 0..n {
            ui.add(
                panes,
                Div::new()
                    .size(w, ui.dim("window_mode.pane_h"))
                    .radius(ui.dim("window_mode.pane_radius"))
                    .border(ui.dim("window_mode.pane_stroke"), color),
            );
        }
        (button, glow)
    })
}

pub fn highlight(ui: &mut Ui, glows: &[Id; 3], mode: WindowMode) {
    for (m, id) in MODES.into_iter().zip(glows) {
        let fill: Option<Fill> = (m == mode).then(|| ui.fill("window_mode_selected"));
        ui.set_fill(*id, fill);
    }
}

pub fn add_scale(ui: &mut Ui, parent: Id, top: f32, right: f32, glass: GlassParams, scale: &Scale) -> (Id, Id) {
    let mut glass = glass;
    let height = ui.dim("window_scale.h");
    glass.radii = ember_proto::display::Radii::all(height * 0.5);
    let pad = ui.dim("window_scale.pad");
    let track_w = ui.dim("window_scale.track_w");
    let value_w = ui.dim("window_scale.value_w");
    let pill = ui.add(
        parent,
        Div::new()
            .row()
            .items(Align::CENTER)
            .abs(None, Some(top), Some(right), None)
            .size(track_w + value_w + pad * 2.0, height)
            .pad_xy(pad, 0.0)
            .glass(glass),
    );
    let slider = ui.slider(pill, WINDOW_SCALE_MIN, WINDOW_SCALE_MAX, WINDOW_SCALE_STEP, scale.value);
    ui.set_slider_pivot(slider, WINDOW_SCALE_DEFAULT, ui.dim("window_scale.unity_position"));
    ui.set_slider_tick(slider, WINDOW_SCALE_DEFAULT, "window_scale.tick_w", "window_scale.tick_h", "window_scale_tick");
    let readout = ui.add(pill, Div::new().w(value_w).center());
    (slider, ui.label(readout, &scale.readout(), "window_scale"))
}
