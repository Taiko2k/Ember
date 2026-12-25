//! The status row (concept2): a light clock and the date, then a battery for the headset, each
//! controller and trackers, above the main window's top-left corner. No backing panel: the
//! text floats on a soft shadow. Batteries come from the host (`system.batteries`, read
//! through libmonado); a device that reports none is left out, and the row shows only the
//! clock when nothing reports. A charge of 20% or less turns amber. Last comes a bar for the
//! graphics memory in use (`system.gpu`), amber when it gets tight and red when nearly full; it
//! is left out when the host has no figures.

use halcyon_l10n::{FluentArgs, Language};
use halcyon_proto::{Command, CommandId, CommandKind, Output, PanelDesc, PanelId, PanelUpdate, Placement, Pose};
use halcyon_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};
use serde::Deserialize;

pub const PANEL: PanelId = PanelId(4);
/// Metres per panel px.
const MM: f32 = 0.001;
/// Logical px the small texts are raised so their baseline meets the clock's.
const BASELINE_LIFT: f32 = 15.0;
/// Gap between the row's bottom and the main window's top, metres.
pub const GAP_M: f32 = 0.020;
/// How often the batteries are asked for.
const POLL_NS: u64 = 20_000_000_000;
pub const LOW_PERCENT: u8 = 20;
/// How often the graphics memory is asked for.
const MEMORY_POLL_NS: u64 = 2_000_000_000;
/// Percent of the graphics memory in use from which the bar is amber, then red.
const TIGHT_PERCENT: u64 = 80;
const FULL_PERCENT: u64 = 92;
const GIB: u64 = 1 << 30;

/// Graphics memory as it is shown, so that the row is only drawn anew when that changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Memory {
    percent: u64,
    used_gb: u64,
    total_gb: u64,
}

impl Memory {
    fn parse(json: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        let (used, total) = (v["vram_used"].as_u64()?, v["vram_total"].as_u64().filter(|t| *t > 0)?);
        let gb = |b: u64| (b + GIB / 2) / GIB;
        Some(Memory { percent: (used.min(total) as u128 * 100 / total as u128) as u64, used_gb: gb(used), total_gb: gb(total) })
    }

    /// Theme names of the bar's colour and the number's text.
    fn look(&self) -> (&'static str, &'static str) {
        match self.percent {
            FULL_PERCENT.. => ("danger", "status_memory_full"),
            TIGHT_PERCENT.. => ("battery_low", "status_battery_low"),
            _ => ("rail_icon", "status_battery"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Battery {
    pub role: String,
    pub percent: u8,
    #[serde(default)]
    pub charging: bool,
}

impl Battery {
    pub fn icon(&self) -> &'static str {
        match self.role.as_str() {
            "head" => "icon:headset",
            "left" | "right" => "icon:wand",
            _ => "icon:tracker",
        }
    }
    /// "L" / "R" next to a controller.
    pub fn side(&self) -> Option<&'static str> {
        match self.role.as_str() {
            "left" => Some("L"),
            "right" => Some("R"),
            _ => None,
        }
    }
    pub fn low(&self) -> bool {
        self.percent <= LOW_PERCENT && !self.charging
    }
}

pub fn parse_batteries(json: &str) -> Vec<Battery> {
    serde_json::from_str(json).unwrap_or_default()
}

/// The status strip’s date in local time.
fn date_text(language: Language, unix_s: i64, utc_offset_s: i32) -> String {
    let days = (unix_s + utc_offset_s as i64).div_euclid(86_400);
    // 1970-01-01 was a Thursday.
    let weekday = ["status-thu", "status-fri", "status-sat", "status-sun", "status-mon", "status-tue", "status-wed"][days.rem_euclid(7) as usize];
    // Civil date from days since the epoch (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let mut args = FluentArgs::new();
    args.set("weekday", language.text(weekday));
    args.set("day", day);
    args.set("month", month);
    language.message("status-date", Some(&args)).into_owned()
}

pub struct Status {
    ui: Ui,
    clock: Option<Id>,
    date: Option<Id>,
    batteries: Vec<Battery>,
    time: (i64, i32),
    language: Language,
    rebuild: bool,
    sent: Option<(Pose, [f32; 2])>,
    next_poll: u64,
    pending: Option<CommandId>,
    memory: Option<Memory>,
    next_memory: u64,
    pending_memory: Option<CommandId>,
}

impl Status {
    pub fn new() -> Self {
        Status {
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            clock: None,
            date: None,
            batteries: Vec::new(),
            time: (0, 0),
            language: Language::En,
            rebuild: true,
            sent: None,
            next_poll: 0,
            pending: None,
            memory: None,
            next_memory: 0,
            pending_memory: None,
        }
    }

    pub fn set_theme(&mut self, toml: &str) {
        let r = if toml.trim().is_empty() { Ok(self.ui.set_theme(Theme::default())) } else { self.ui.reload_theme(toml) };
        if r.unwrap_or(false) {
            self.clock = None;
            self.date = None;
            self.rebuild = true;
        }
    }

    pub fn set_language(&mut self, language: Language) {
        self.language = language;
        self.set_time(self.time.0, self.time.1);
    }

    pub fn set_time(&mut self, unix_s: i64, utc_offset_s: i32) {
        self.time = (unix_s, utc_offset_s);
        if let Some(c) = self.clock {
            self.ui.set_text(c, &crate::model::clock_text(unix_s, utc_offset_s));
        }
        if let Some(d) = self.date {
            self.ui.set_text(d, &date_text(self.language, unix_s, utc_offset_s));
        }
    }

    pub fn batteries(&self) -> &[Battery] {
        &self.batteries
    }

    /// Asks the host for what is due, one thing at a time; `id` is the command id to use.
    pub fn poll(&mut self, now_ns: u64, id: CommandId, out: &mut Output) -> bool {
        if self.poll_batteries(now_ns, id, out) {
            return true;
        }
        if now_ns < self.next_memory || self.pending_memory.is_some() {
            return false;
        }
        self.next_memory = now_ns + MEMORY_POLL_NS;
        self.pending_memory = Some(id);
        out.commands.push(Command { id, kind: CommandKind::Host { name: "system.gpu".into(), args_json: "{}".into() } });
        true
    }

    fn poll_batteries(&mut self, now_ns: u64, id: CommandId, out: &mut Output) -> bool {
        if now_ns < self.next_poll || self.pending.is_some() {
            return false;
        }
        self.next_poll = now_ns + POLL_NS;
        self.pending = Some(id);
        out.commands.push(Command { id, kind: CommandKind::Host { name: "system.batteries".into(), args_json: "{}".into() } });
        true
    }

    /// A command result; true when it was for this row.
    pub fn result(&mut self, id: CommandId, body: Option<&str>) -> bool {
        if self.pending_memory == Some(id) {
            self.pending_memory = None;
            let new = body.and_then(Memory::parse);
            if new != self.memory {
                self.memory = new;
                self.rebuild = true;
            }
            return true;
        }
        if self.pending != Some(id) {
            return false;
        }
        self.pending = None;
        let new = body.map(parse_batteries).unwrap_or_default();
        if new != self.batteries {
            self.batteries = new;
            self.rebuild = true;
        }
        true
    }

    fn build(&mut self) {
        self.rebuild = false;
        let ui = &mut self.ui;
        ui.clear();
        let halo = ui.theme().shadow("status");
        let root = ui.root();
        let row = ui.add(root, Div::new().row().items(Align::FLEX_END).gap(ui.dim("status.gap")).pad(ui.dim("status.pad")));
        let floating = |ui: &mut Ui, parent: Id| {
            // The icon, outline and text share one horizontal middle.
            let mut d = Div::new().row().items(Align::CENTER).gap(ui.dim("space.sm"));
            if let Some(h) = halo {
                d = d.shadow(h).radius(ui.dim("radius.md"));
            }
            ui.add(parent, d)
        };
        let mut time = Div::new().row().items(Align::FLEX_END).gap(18.0);
        if let Some(h) = halo {
            time = time.shadow(h).radius(ui.dim("radius.lg"));
        }
        let time = ui.add(row, time);
        self.clock = Some(ui.label(time, &crate::model::clock_text(self.time.0, self.time.1), "status_clock"));
        // Boxes line up by their bottom edge, so the big clock's letters sit higher than the small texts'.
        // Padding (not margin, which a bottom-aligned box ignores) raises the others by the difference.
        let date = ui.add(time, Div::new().pad_ltrb(0.0, 0.0, 0.0, BASELINE_LIFT));
        self.date = Some(ui.label(date, &date_text(self.language, self.time.0, self.time.1), "status_date"));
        for b in &self.batteries {
            let group = ui.add(row, Div::new().pad_ltrb(0.0, 0.0, 0.0, BASELINE_LIFT));
            let cell = floating(ui, group);
            let colour = if b.low() { "battery_low" } else { "rail_icon" };
            ui.icon(cell, b.icon(), ui.dim("status.icon"), Some(colour));
            if let Some(side) = b.side() {
                ui.label(cell, side, "status_side");
            }
            // The battery: an outline with a fill bar for the charge, and a small nub.
            let (w, h) = (ui.dim("status.battery_w"), ui.dim("status.battery_h"));
            let c = ui.color(colour);
            let body = ui.add(cell, Div::new().row().items(Align::CENTER));
            let outline = ui.add(body, Div::new().size(w, h).pad(3.0).radius(4.0).border(2.0, c));
            let inner = (w - 6.0 - 4.0) * (b.percent as f32 / 100.0).clamp(0.05, 1.0);
            ui.add(outline, Div::new().size(inner, h - 10.0).margin_xy(2.0, 2.0).radius(1.5).fill(halcyon_proto::display::Fill::Solid(c)));
            ui.add(body, Div::new().size(3.0, h * 0.4).margin_ltrb(1.0, 0.0, 0.0, 0.0).radius(1.0).fill(halcyon_proto::display::Fill::Solid(c)));
            let style = if b.low() { "status_battery_low" } else { "status_battery" };
            ui.label(cell, &format!("{}%", b.percent), style);
        }
        if let Some(m) = &self.memory {
            let group = ui.add(row, Div::new().pad_ltrb(0.0, 0.0, 0.0, BASELINE_LIFT));
            let cell = floating(ui, group);
            ui.label(cell, "VRAM", "status_side");
            let (colour, style) = m.look();
            let c = ui.color(colour);
            let (w, h) = (ui.dim("status.memory_w"), ui.dim("status.battery_h"));
            let outline = ui.add(cell, Div::new().size(w, h).pad(3.0).radius(4.0).border(2.0, c));
            let inner = (w - 10.0) * (m.percent as f32 / 100.0).max(0.03);
            ui.add(outline, Div::new().size(inner, h - 10.0).margin_xy(2.0, 2.0).radius(1.5).fill(halcyon_proto::display::Fill::Solid(c)));
            ui.label(cell, &format!("{} / {} GB", m.used_gb, m.total_gb), style);
        }
    }

    /// The row's panel, its bottom-left corner over the main window's top-left corner.
    pub fn output(&mut self, frame: &crate::model::MainFrame, visible: bool, out: &mut Output) {
        if !visible {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PANEL });
            }
            return;
        }
        if self.rebuild {
            self.build();
        }
        let dl = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        let size = dl.as_ref().map(|d| d.size).or(self.sent.map(|s| s.1));
        let Some(size) = size else { return };
        let m = glam::Vec2::new(size[0], size[1]) * MM;
        let pad = self.ui.dim("status.pad") * MM;
        // The panel's padding sits outside the window's edge so the text lines up with it.
        let pose = frame.attach(frame.left() - pad, frame.top() + GAP_M - pad, m, -1.0, -1.0);
        match dl {
            Some(mut dl) => {
                // An invisible backing over the row, so the laser stops at it rather than passing through.
                let pad = self.ui.dim("status.pad");
                dl.prims.push(halcyon_proto::display::Primitive::InputRegion(halcyon_proto::display::Rect::new(
                    pad,
                    pad,
                    (dl.size[0] - 2.0 * pad).max(0.0),
                    (dl.size[1] - 2.0 * pad).max(0.0),
                )));
                if self.sent.is_none_or(|(_, s)| s != dl.size) {
                    out.panels.push(PanelUpdate::Set {
                        id: PANEL,
                        desc: PanelDesc { width_m: m.x, placement: Placement::Anchor(pose), display: dl, interactive: true, accepts: Vec::new() },
                    });
                } else {
                    out.panels.push(PanelUpdate::Display { id: PANEL, display: dl });
                    if self.sent.is_some_and(|(p, _)| p != pose) {
                        out.panels.push(PanelUpdate::Place { id: PANEL, placement: Placement::Anchor(pose) });
                    }
                }
            }
            None => {
                if self.sent.is_some_and(|(p, _)| p != pose) {
                    out.panels.push(PanelUpdate::Place { id: PANEL, placement: Placement::Anchor(pose) });
                }
            }
        }
        self.sent = Some((pose, size));
    }

    /// Forget what was sent (after a host restart or state restore).
    pub fn resend(&mut self) {
        self.sent = None;
        self.rebuild = true;
    }
}

impl Default for Status {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(date_text(Language::En, 0, 0), "Thu 1 Jan");
        assert_eq!(date_text(Language::Ja, 0, 0), "1月1日（木）");
        // 2026-12-19 12:00 UTC
        assert_eq!(date_text(Language::En, 1_797_681_600, 0), "Sat 19 Dec");
        assert_eq!(date_text(Language::En, 1_797_724_799, 3600), "Sun 20 Dec", "local time");
    }

    #[test]
    fn batteries_parse_and_poll() {
        let v = parse_batteries(r#"[{"role":"head","percent":68,"charging":false},{"role":"right","percent":14,"charging":false}]"#);
        assert_eq!(v.len(), 2);
        assert!(v[1].low() && !v[0].low());
        assert_eq!(v[1].side(), Some("R"));
        let mut s = Status::new();
        let mut out = Output::default();
        assert!(s.poll(0, CommandId(7), &mut out));
        assert!(s.poll(1, CommandId(8), &mut out), "the graphics memory");
        assert!(!s.poll(2, CommandId(9), &mut out), "each only once at a time");
        assert!(s.result(CommandId(7), Some(r#"[{"role":"left","percent":90}]"#)));
        assert_eq!(s.batteries().len(), 1);
        assert!(!s.poll(1_000, CommandId(9), &mut out), "next poll in 20 s");
        assert!(s.result(CommandId(8), Some(r#"{"busy":3,"vram_used":21474836480,"vram_total":25753026560}"#)));
        assert_eq!(s.memory, Some(Memory { percent: 83, used_gb: 20, total_gb: 24 }));
        assert!(!s.poll(MEMORY_POLL_NS, CommandId(9), &mut out) && s.poll(MEMORY_POLL_NS + 1, CommandId(9), &mut out));
        assert!(s.result(CommandId(9), Some("null")) && s.memory.is_none(), "no figures, no bar");
        let frame = crate::model::MainFrame::default();
        s.output(&frame, true, &mut out);
        assert!(out.panels.iter().any(|p| matches!(p, PanelUpdate::Set { id: PANEL, .. })));
    }

    #[test]
    fn the_memory_bar_turns_amber_then_red() {
        let look = |used: u64| Memory::parse(&format!(r#"{{"vram_used":{used},"vram_total":100}}"#)).unwrap().look().0;
        assert_eq!([0, 79, 80, 91, 92, 100, 130].map(look), ["rail_icon", "rail_icon", "battery_low", "battery_low", "danger", "danger", "danger"]);
        assert_eq!(Memory::parse(r#"{"vram_used":null,"vram_total":null}"#), None);
        assert_eq!(Memory::parse(r#"{"vram_used":0,"vram_total":0}"#), None);
    }
}
