use serde::{Deserialize, Serialize};
use underworld_layout::interact::quantize_window_scale;
use underworld_layout::spec::{WINDOW_SCALE_DEFAULT, WINDOW_SCALE_MAX, WINDOW_SCALE_MIN, WINDOW_SCALE_STEP};
use underworld_proto::{Button, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose};
use underworld_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

pub const SCALE_KEY: &str = "underworld_window_scale";
const SAVE_DELAY_NS: u64 = 1_000_000_000;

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
}

/// The window controls under the main window (concept2): the grab bar (the mover, FEATURES
/// 3.14: hold the trigger on it to swing the whole dashboard around the head) and, right of
/// centre, the window size slider. They float with no backing panel.
pub const PANEL: PanelId = PanelId(5);
const MM: f32 = 0.001;
/// Gap between the main window's bottom and the controls, metres.
pub const GAP_M: f32 = 0.012;
/// Room kept free at the window's corner for its resize grip, px.
const GRIP_CLEARANCE: f32 = 34.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CtlEvent {
    /// The slider moved to this value.
    Scale(f32),
    /// The slider was let go.
    ScaleReleased,
    /// Trigger down on the grab bar / up again.
    Grab(Hand),
    Release(Hand),
    /// The pointer moved onto a control (hover feedback).
    Hover(Hand),
}

pub struct WindowControls {
    pub ui: Ui,
    slider: Option<Id>,
    bar: Option<(Id, Id)>,
    /// The window's width in panel px (0 until known): the strip spans it.
    width_px: f32,
    hand: Option<Hand>,
    grabbing: Option<Hand>,
    rebuild: bool,
    sent: Option<(Pose, [f32; 2])>,
}

impl WindowControls {
    pub fn new() -> Self {
        WindowControls {
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            slider: None,
            bar: None,
            width_px: 0.0,
            hand: None,
            grabbing: None,
            rebuild: true,
            sent: None,
        }
    }

    pub fn set_theme(&mut self, toml: &str) {
        let r = if toml.trim().is_empty() { Ok(self.ui.set_theme(Theme::default())) } else { self.ui.reload_theme(toml) };
        if r.unwrap_or(false) {
            self.slider = None;
            self.bar = None;
            self.rebuild = true;
        }
    }

    pub fn grabbing(&self) -> Option<Hand> {
        self.grabbing
    }

    pub fn dragging(&self) -> bool {
        self.ui.dragging_slider()
    }

    pub fn set_scale(&mut self, scale: &Scale) {
        if let Some(slider) = self.slider {
            self.ui.set_slider(slider, scale.value);
        }
    }

    fn height(&self) -> f32 {
        self.ui.dim("controls.h")
    }

    fn build(&mut self, scale: &Scale) {
        self.rebuild = false;
        let lit = self.grabbing.is_some();
        let ui = &mut self.ui;
        ui.clear();
        let halo = ui.theme().shadow("float");
        let root = ui.root();
        let h = ui.dim("controls.h");
        let hit_w = ui.dim("controls.grab_hit_w");
        let gap = ui.dim("controls.gap");
        let track = ui.dim("window_scale.track_w");
        let small_square = 10.0;
        let large_square = 16.0;
        let icon_gap = ui.dim("window_scale.pad");
        let icon_color = ui.color("secondary");
        // Clear space after the larger square: the window's resize grip sits at this corner.
        let trailing = large_square + 2.0 * icon_gap + GRIP_CLEARANCE;
        // The strip is as wide as the window: the grab bar sits on its centre line and the size
        // slider at its right edge (two equal halves on either side of the bar).
        let column = ui.add(root, Div::new().col());
        let mut strip = Div::new().row().items(Align::CENTER).h(h);
        if self.width_px > 0.0 {
            strip = strip.w(self.width_px);
        }
        let row = ui.add(column, strip);
        ui.add(row, Div::new().w(0.0).grow(1.0).h(h));
        let hit = ui.add(row, Div::new().size(hit_w, h).center().interactive());
        let bar_fill = if lit { ui.fill("accent") } else { ui.fill("sheet.window_bar") };
        let mut bar = Div::new().size(ui.dim("controls.grab_w"), ui.dim("controls.grab_h")).radius(ui.dim("controls.grab_h") * 0.5).fill(bar_fill);
        if let Some(h) = halo {
            bar = bar.shadow(h);
        }
        let bar = ui.add(hit, bar);
        self.bar = Some((hit, bar));
        let cluster = ui.add(row, Div::new().row().items(Align::CENTER).w(0.0).grow(1.0).h(h));
        ui.add(cluster, Div::new().grow(1.0).h(h));
        let left_icon = ui.add(cluster, Div::new().size(gap, h));
        ui.add(left_icon, Div::new().size(small_square, small_square).radius(2.5).border(1.7, icon_color)
            .abs(None, Some((h - small_square) * 0.5), Some(icon_gap), None));
        let right = ui.add(cluster, Div::new().row().items(Align::CENTER).w(track));
        let slider = ui.slider(right, WINDOW_SCALE_MIN, WINDOW_SCALE_MAX, WINDOW_SCALE_STEP, scale.value);
        ui.set_slider_pivot(slider, 1.0, ui.dim("window_scale.unity_position"));
        let right_icon = ui.add(cluster, Div::new().size(trailing, h));
        ui.add(right_icon, Div::new().size(large_square, large_square).radius(4.0).border(1.7, icon_color)
            .abs(Some(icon_gap), Some((h - large_square) * 0.5), None, None));
        self.slider = Some(slider);
    }

    fn ui_hovered_bar(&self) -> bool {
        self.bar.is_some_and(|(hit, _)| self.ui.hovered() == Some(hit))
    }

    fn paint_bar(&mut self) {
        let lit = self.grabbing.is_some() || self.ui_hovered_bar();
        if let Some((_, bar)) = self.bar {
            let f = if lit { self.ui.fill("accent") } else { self.ui.fill("sheet.window_bar") };
            self.ui.set_fill(bar, Some(f));
        }
    }

    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind) -> Vec<CtlEvent> {
        if (self.ui.dragging_slider() || self.grabbing.is_some()) && self.hand != Some(hand) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut events = Vec::new();
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
            }
            PointerKind::Leave => {
                if !self.ui.dragging_slider() && self.grabbing.is_none() {
                    self.hand = None;
                    events = self.ui.pointer_leave();
                }
            }
            PointerKind::Down(Button::Primary) => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
                if self.ui_hovered_bar() {
                    self.grabbing = Some(hand);
                    out.push(CtlEvent::Grab(hand));
                } else {
                    events.extend(self.ui.pointer_down());
                }
            }
            PointerKind::Up(Button::Primary) => {
                if let Some(h) = self.grabbing.take() {
                    out.push(CtlEvent::Release(h));
                }
                let released = self.ui.dragging_slider();
                events = if x >= 0.0 { self.ui.pointer_move(x, y) } else { self.ui.pointer_leave() };
                events.extend(self.ui.pointer_up());
                if released {
                    out.push(CtlEvent::ScaleReleased);
                }
            }
            _ => {}
        }
        for e in events {
            match e {
                underworld_ui::Event::SliderChanged(id, v) if self.slider == Some(id) => out.push(CtlEvent::Scale(v)),
                underworld_ui::Event::HoverChanged(Some(_)) => out.push(CtlEvent::Hover(hand)),
                _ => {}
            }
        }
        self.paint_bar();
        out
    }

    /// Lets go of a grab (the overlay hid or the hand went away).
    pub fn cancel(&mut self) -> Option<Hand> {
        let h = self.grabbing.take();
        self.paint_bar();
        h
    }

    /// The panel centred under the main window.
    pub fn output(&mut self, frame: &crate::model::MainFrame, scale: &Scale, visible: bool, out: &mut Output) -> Option<(f32, f32)> {
        if !visible {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PANEL });
            }
            return None;
        }
        let width = (frame.size.x / MM).round();
        if width != self.width_px && !self.ui.dragging_slider() {
            self.width_px = width;
            self.rebuild = true;
        }
        if self.rebuild && !self.ui.dragging_slider() {
            self.build(scale);
        }
        let dl = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        let size = dl.as_ref().map(|d| d.size).or(self.sent.map(|s| s.1))?;
        let m = glam::Vec2::new(size[0], size[1]) * MM;
        let pose = frame.attach(0.0, -frame.top() - GAP_M, m, 0.0, 1.0);
        match dl {
            Some(dl) if self.sent.is_none_or(|(_, s)| s != dl.size) => out.panels.push(PanelUpdate::Set {
                id: PANEL,
                desc: PanelDesc { width_m: m.x, placement: Placement::Anchor(pose), display: dl, interactive: true, accepts: Vec::new() },
            }),
            Some(dl) => out.panels.push(PanelUpdate::Display { id: PANEL, display: dl }),
            None => {}
        }
        if self.sent.is_some_and(|(p, s)| s == size && p != pose) {
            out.panels.push(PanelUpdate::Place { id: PANEL, placement: Placement::Anchor(pose) });
        }
        self.sent = Some((pose, size));
        // The controls' bottom edge in the anchor's frame (y, z): the keyboard hangs below it.
        let p = frame.point(0.0, -frame.top() - GAP_M - m.y);
        Some((p.y, p.z))
    }

    pub fn release_slider(&mut self) -> bool {
        if !self.ui.dragging_slider() {
            return false;
        }
        self.ui.pointer_leave();
        self.ui.pointer_up();
        self.hand = None;
        true
    }

    pub fn bottom(&self, frame: &crate::model::MainFrame) -> (f32, f32) {
        let p = frame.point(0.0, -frame.top() - GAP_M - self.height() * MM);
        (p.y, p.z)
    }

    pub fn resend(&mut self) {
        self.sent = None;
        self.rebuild = true;
    }

    #[cfg(test)]
    pub fn bar_centre(&mut self) -> Option<(f32, f32)> {
        let (hit, _) = self.bar?;
        self.ui.layout();
        let r = self.ui.rect(hit);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }

    #[cfg(test)]
    pub fn slider_rect(&mut self) -> Option<[f32; 4]> {
        let s = self.slider?;
        self.ui.layout();
        let r = self.ui.rect(s);
        Some([r.x, r.y, r.w, r.h])
    }
}

impl Default for WindowControls {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grab_bar_grabs_and_slider_drags() {
        let mut c = WindowControls::new();
        let scale = Scale::default();
        let mut out = Output::default();
        let frame = crate::model::MainFrame::default();
        assert!(c.output(&frame, &scale, true, &mut out).is_some());
        let (x, y) = c.bar_centre().unwrap();
        c.pointer(Hand::Right, x, y, PointerKind::Enter);
        let e = c.pointer(Hand::Right, x, y, PointerKind::Down(Button::Primary));
        assert_eq!(e, vec![CtlEvent::Grab(Hand::Right)]);
        assert!(c.pointer(Hand::Left, x, y, PointerKind::Down(Button::Primary)).is_empty(), "other hand ignored");
        let e = c.pointer(Hand::Right, x, y, PointerKind::Up(Button::Primary));
        assert_eq!(e[0], CtlEvent::Release(Hand::Right));
        let [sx, sy, sw, sh] = c.slider_rect().unwrap();
        let (cy, x0) = (sy + sh * 0.5, sx + 2.0);
        c.pointer(Hand::Right, x0, cy, PointerKind::Move);
        c.pointer(Hand::Right, x0, cy, PointerKind::Down(Button::Primary));
        let e = c.pointer(Hand::Right, sx + sw - 2.0, cy, PointerKind::Move);
        assert!(e.iter().any(|e| matches!(e, CtlEvent::Scale(v) if *v > 1.0)), "{e:?}");
        let e = c.pointer(Hand::Right, sx + sw - 2.0, cy, PointerKind::Up(Button::Primary));
        assert!(e.contains(&CtlEvent::ScaleReleased));
    }
}
