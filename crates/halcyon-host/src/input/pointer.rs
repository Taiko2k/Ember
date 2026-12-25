//! Pointer smoothing and the click hold (FEATURES 6.7 `click_freeze_time_ms`).
//!
//! The hold: after each press (200 ms) and each release (250 ms) the
//! position sent to GNOME stays on the held point and aim movement is ignored, except that
//! while the button is held, aiming more than `drag_deg` (4°) away from the held point starts a
//! drag. A press during a hold lands exactly on the held point, so the jerk of a trigger pull
//! can't split a double-click. Angles, not pixels: the threshold means the same at any panel
//! distance or scale.
//!
//! Times are plain seconds (f64) so the logic is testable without a clock.

use crate::input::hints::{Button, Hints, Way};
use glam::{Quat, Vec3};

/// One Euro filter (Casiez et al. 2012) over a 2D point: a low-pass whose cutoff rises with
/// speed, so slow aiming is steady and fast moves don't lag.
#[derive(Clone, Copy, Debug)]
pub struct OneEuro {
    pub min_cutoff: f64,
    pub beta: f64,
    pub d_cutoff: f64,
    state: Option<([f64; 2], [f64; 2], f64)>, // value, derivative, time
}

fn alpha(cutoff: f64, dt: f64) -> f64 {
    let tau = 1.0 / (2.0 * std::f64::consts::PI * cutoff);
    1.0 / (1.0 + tau / dt)
}

impl OneEuro {
    pub fn new(min_cutoff: f64, beta: f64) -> Self {
        Self { min_cutoff, beta, d_cutoff: 1.0, state: None }
    }
    pub fn reset(&mut self) {
        self.state = None;
    }
    pub fn filter(&mut self, t: f64, x: [f64; 2]) -> [f64; 2] {
        let Some((prev, dprev, tp)) = self.state else {
            self.state = Some((x, [0.0; 2], t));
            return x;
        };
        let dt = (t - tp).max(1e-4);
        let dx = [(x[0] - prev[0]) / dt, (x[1] - prev[1]) / dt];
        let ad = alpha(self.d_cutoff, dt);
        let dh = [dprev[0] + ad * (dx[0] - dprev[0]), dprev[1] + ad * (dx[1] - dprev[1])];
        let speed = (dh[0] * dh[0] + dh[1] * dh[1]).sqrt();
        let a = alpha(self.min_cutoff + self.beta * speed, dt);
        let out = [prev[0] + a * (x[0] - prev[0]), prev[1] + a * (x[1] - prev[1])];
        self.state = Some((out, dh, t));
        out
    }
}

/// A point on the panel: monitor logical px and its world position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub px: (f64, f64),
    pub world: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub struct HoldCfg {
    pub after_press: f64,
    pub after_release: f64,
    pub drag_deg: f32,
}

#[derive(Clone, Copy, Debug)]
struct Hold {
    at: Hit,
    start: f64,
    until: f64,
    kind: &'static str,
}

#[derive(Debug, Default)]
pub struct ClickHold {
    pub cfg: Option<HoldCfg>,
    hold: Option<Hold>,
    button: bool,
    /// Log lines (also sent to `log`), kept for the unit tests.
    pub events: Vec<String>,
}

fn angle_deg(a: Vec3, b: Vec3) -> f32 {
    a.normalize_or_zero().dot(b.normalize_or_zero()).clamp(-1.0, 1.0).acos().to_degrees()
}

impl ClickHold {
    pub fn new(cfg: HoldCfg) -> Self {
        Self { cfg: Some(cfg), ..Default::default() }
    }

    fn cfg(&self) -> HoldCfg {
        self.cfg.expect("ClickHold::new")
    }

    fn note(&mut self, line: String) {
        log::info!("{line}");
        self.events.push(line);
    }

    fn end(&mut self, t: f64, reason: String) {
        if let Some(h) = self.hold.take() {
            self.note(format!(
                "[hold] END after {:.0} ms, reason {reason}; was holding ({:.0}, {:.0}) since the {}",
                (t - h.start) * 1e3, h.at.px.0, h.at.px.1, h.kind
            ));
        }
    }

    pub fn active(&self) -> bool {
        self.hold.is_some()
    }

    /// Once per frame before the button events. `ray`: (origin, direction) of the owning hand's
    /// aim. `live`: the (smoothed) hit. Returns the position to send.
    pub fn update(&mut self, t: f64, ray: Option<(Vec3, Vec3)>, live: Option<Hit>) -> Option<Hit> {
        if let Some(h) = self.hold {
            if t >= h.until {
                self.end(t, "time".into());
            } else if let (true, Some((o, dir))) = (self.button, ray) {
                let a = angle_deg(dir, h.at.world - o);
                if a > self.cfg().drag_deg {
                    self.end(t, format!("drag escape ({a:.1}° > {:.1}°)", self.cfg().drag_deg));
                }
            }
        }
        match self.hold {
            Some(h) => Some(h.at),
            None => live,
        }
    }

    /// A button press. Lands on the held point if a hold is active, else on `live`.
    /// Returns the position the press is sent at (None = not on the panel: no press).
    pub fn press(&mut self, t: f64, live: Option<Hit>) -> Option<Hit> {
        let (at, on_hold) = match (self.hold, live) {
            (Some(h), _) => (h.at, true),
            (None, Some(l)) => (l, false),
            (None, None) => return None,
        };
        self.button = true;
        if let Some(h) = self.hold {
            if let Some(l) = live {
                let d = ((l.px.0 - h.at.px.0).powi(2) + (l.px.1 - h.at.px.1).powi(2)).sqrt();
                self.note(format!("[hold] press during the {} hold: sent at the held point, live aim was {d:.0} logical px away", h.kind));
            }
        }
        self.hold = Some(Hold { at, start: t, until: t + self.cfg().after_press, kind: "press" });
        self.note(format!(
            "[hold] START (press) at ({:.0}, {:.0}) for {:.0} ms{}",
            at.px.0, at.px.1, self.cfg().after_press * 1e3, if on_hold { ", same point as the previous hold" } else { "" }
        ));
        Some(at)
    }

    /// A button release. Holds at the held point, else at the last position sent.
    pub fn release(&mut self, t: f64, last_sent: Option<Hit>) {
        self.button = false;
        let Some(at) = self.hold.map(|h| h.at).or(last_sent) else { return };
        self.hold = Some(Hold { at, start: t, until: t + self.cfg().after_release, kind: "release" });
        self.note(format!("[hold] START (release) at ({:.0}, {:.0}) for {:.0} ms", at.px.0, at.px.1, self.cfg().after_release * 1e3));
    }

    /// Clears everything (overlay hidden, hand lost).
    pub fn cancel(&mut self, t: f64, why: &str) {
        self.button = false;
        self.end(t, why.into());
    }

    /// Where to draw the owner's ring and whether it is amber (holding). Outside a hold the ring
    /// is exactly on the live hit (the beam's end): no smoothing, no easing.
    pub fn ring(&self, live: Option<Vec3>) -> Option<(Vec3, bool)> {
        match self.hold {
            Some(h) => Some((h.at.world, true)),
            None => live.map(|l| (l, false)),
        }
    }
}

/// The same hold for a hand's laser on the file manager's page, with how the ring lies there.
#[derive(Debug)]
pub struct PageHold {
    hold: ClickHold,
    turn: Quat,
}

impl PageHold {
    pub fn new(cfg: HoldCfg) -> Self {
        Self { hold: ClickHold::new(cfg), turn: Quat::IDENTITY }
    }

    pub fn active(&self) -> bool {
        self.hold.active()
    }

    /// Once per frame before the button: where the laser counts as being on the page. Off the page
    /// (`live`: None) nothing is held.
    pub fn point(&mut self, t: f64, ray: (Vec3, Vec3), live: Option<(Hit, Quat)>) -> Option<(Hit, Quat)> {
        let Some((hit, turn)) = live else {
            self.hold.cancel(t, "off the page");
            return None;
        };
        let at = self.hold.update(t, Some(ray), Some(hit))?;
        Some((at, if self.hold.active() { self.turn } else { turn }))
    }

    /// The trigger; `on`: what `point` said, None when it is not for the page.
    pub fn button(&mut self, t: f64, pressed: bool, on: Option<(Hit, Quat)>) {
        match on {
            Some((hit, turn)) if pressed => {
                self.turn = turn;
                self.hold.press(t, Some(hit));
            }
            Some((hit, turn)) if self.hold.button => {
                self.turn = turn;
                self.hold.release(t, Some(hit));
            }
            _ => self.hold.cancel(t, "not a click on the page"),
        }
    }
}

/// The laser of `hand` is on a desktop window. `scrolls`: it is also the hand that has the pointer.
pub fn hints(hand: usize, scrolls: bool, out: &mut Hints) {
    out.press("Click");
    out.add(Button::Trigger, Way::Hold, "Drag");
    if scrolls {
        out.add(Button::Stick, Way::UpDown, "Scroll");
    }
    out.add(Button::B, Way::Press, "Right-click");
    if hand == 0 {
        // Y is the right button itself there (gestures.rs), so it has no second use.
        out.block(Button::B);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Panel 1.6 m x 0.9 m at z = -1, logical 2560 x 1440; controller at the origin.
    fn world(px: (f64, f64)) -> Vec3 {
        Vec3::new(((px.0 / 2560.0 - 0.5) * 1.6) as f32, ((0.5 - px.1 / 1440.0) * 0.9) as f32, -1.0)
    }
    fn hit(px: (f64, f64)) -> Hit {
        Hit { px, world: world(px) }
    }
    fn ray(px: (f64, f64)) -> Option<(Vec3, Vec3)> {
        Some((Vec3::ZERO, world(px).normalize()))
    }
    fn cfg() -> HoldCfg {
        HoldCfg { after_press: 0.200, after_release: 0.250, drag_deg: 4.0 }
    }

    /// The previous rule (24 logical px escape radius, 300 ms after press and release; its own timings, independent of the new defaults), as it
    /// was in main.rs, for comparison.
    struct OldRule {
        freeze: Option<((f64, f64), f64)>,
    }
    impl OldRule {
        fn frozen(&mut self, t: f64, p: (f64, f64)) -> (f64, f64) {
            if let Some((f, until)) = self.freeze {
                let far = ((p.0 - f.0).powi(2) + (p.1 - f.1).powi(2)).sqrt() > 24.0;
                if t < until && !far {
                    return f;
                }
                self.freeze = None;
            }
            p
        }
    }

    // The logged double-click (first prototype, 09:34:43.431 / .511 / .618): DOWN at
    // (1355, 140), UP 80 ms later, DOWN 107 ms after the UP at (1358, 147). The trigger pull
    // jerks the aim; the frames in between are scripted with a 30 px jerk (1.1°).
    const SCRIPT: &[(f64, (f64, f64), Option<bool>)] = &[
        (0.000, (1355.0, 140.0), None),
        (0.011, (1355.0, 140.0), Some(true)),  // DOWN
        (0.022, (1372.0, 158.0), None),        // jerk while the trigger travels
        (0.033, (1381.0, 162.0), None),        // 31 px away: beyond the old 24 px radius
        (0.044, (1366.0, 151.0), None),
        (0.091, (1358.0, 147.0), Some(false)), // UP
        (0.120, (1350.0, 139.0), None),
        (0.160, (1344.0, 136.0), None),
        (0.198, (1358.0, 147.0), Some(true)),  // second DOWN, 107 ms after the UP
        (0.230, (1362.0, 151.0), None),
        (0.278, (1362.0, 151.0), Some(false)), // second UP
    ];

    #[test]
    fn on_the_page_the_dot_stays_for_a_second_click_and_a_drag_gets_away() {
        let mut h = PageHold::new(HoldCfg { after_press: 0.2, after_release: 0.25, drag_deg: 4.0 });
        let at = |x: f64| Some((hit((x, 700.0)), Quat::IDENTITY));
        let ray = |x: f64| (Vec3::ZERO, world((x, 700.0)).normalize());
        let point = |h: &mut PageHold, t: f64, x: f64| h.point(t, ray(x), at(x)).unwrap().0.px.0;
        assert_eq!(point(&mut h, 0.0, 1000.0), 1000.0);
        h.button(0.0, true, at(1000.0));
        assert_eq!(point(&mut h, 0.1, 1040.0), 1000.0, "the pull of the trigger shakes it");
        h.button(0.1, false, at(1000.0));
        assert_eq!(point(&mut h, 0.3, 1060.0), 1000.0, "until the second click");
        h.button(0.3, true, at(1000.0));
        h.button(0.35, false, at(1000.0));
        assert_eq!(point(&mut h, 0.61, 1060.0), 1060.0, "then it follows again");
        // A drag: far enough while the button is held, or off the page.
        h.button(1.0, true, at(1000.0));
        assert_eq!(point(&mut h, 1.05, 1300.0), 1300.0);
        h.button(1.1, false, None);
        h.button(2.0, true, at(1000.0));
        assert!(h.point(2.05, ray(1000.0), None).is_none() && !h.active());
        // A release that began elsewhere holds nothing.
        h.button(2.1, false, None);
        h.button(3.0, false, at(1000.0));
        assert!(!h.active());
    }

    #[test]
    fn double_click_lands_on_the_same_point() {
        let mut h = ClickHold::new(cfg());
        let mut downs = Vec::new();
        let mut last = None;
        for &(t, px, ev) in SCRIPT {
            let sent = h.update(t, ray(px), Some(hit(px)));
            match ev {
                Some(true) => downs.push(h.press(t, Some(hit(px))).unwrap().px),
                Some(false) => h.release(t, last.or(sent)),
                None => {}
            }
            last = h.update(t, ray(px), Some(hit(px)));
            // While held, the sent position never moves.
            assert_eq!(last.unwrap().px, (1355.0, 140.0), "t={t}");
        }
        assert_eq!(downs, vec![(1355.0, 140.0), (1355.0, 140.0)]);
        for e in &h.events {
            println!("{e}");
        }
    }

    #[test]
    fn old_rule_split_the_double_click() {
        let mut o = OldRule { freeze: None };
        let mut downs = Vec::new();
        let mut last = (0.0, 0.0);
        for &(t, px, ev) in SCRIPT {
            match ev {
                Some(true) => {
                    let p = o.frozen(t, px);
                    downs.push(p);
                    o.freeze = Some((p, t + 0.3));
                    last = p;
                }
                Some(false) => {
                    let p = o.frozen(t, last);
                    o.freeze = Some((p, t + 0.3));
                }
                None => last = o.frozen(t, px),
            }
        }
        assert_ne!(downs[0], downs[1], "the old rule reproduces the logged miss: {downs:?}");
    }

    #[test]
    fn drag_escapes_after_four_degrees_only_while_held() {
        let mut h = ClickHold::new(cfg());
        let p0 = (1280.0, 720.0);
        h.press(0.0, Some(hit(p0)));
        // 3° away (52 mm at 1 m = 84 px): still held.
        let p3 = (1280.0 + 84.0, 720.0);
        assert_eq!(h.update(0.05, ray(p3), Some(hit(p3))).unwrap().px, p0);
        // 5° away (87 mm = 140 px): drag starts, live position is sent.
        let p5 = (1280.0 + 140.0, 720.0);
        assert_eq!(h.update(0.10, ray(p5), Some(hit(p5))).unwrap().px, p5);
        assert!(h.events.iter().any(|e| e.contains("drag escape")));
        // Release; aiming far away without the button does NOT end the release hold early.
        h.release(0.20, Some(hit(p5)));
        let far = (200.0, 200.0);
        assert_eq!(h.update(0.30, ray(far), Some(hit(far))).unwrap().px, p5);
        assert_eq!(h.update(0.44, ray(far), Some(hit(far))).unwrap().px, p5); // 240 ms: still held
        assert_eq!(h.update(0.46, ray(far), Some(hit(far))).unwrap().px, far); // 250 ms passed
        assert!(h.events.last().unwrap().contains("reason time"));
    }

    #[test]
    fn ring_is_amber_while_held_then_exactly_on_the_live_hit() {
        let mut h = ClickHold::new(cfg());
        let p0 = (1000.0, 500.0);
        let p1 = (1010.0, 505.0);
        h.press(0.0, Some(hit(p0)));
        let (pos, amber) = h.ring(Some(world(p1))).unwrap();
        assert!(amber && pos == world(p0));
        h.update(0.21, ray(p1), Some(hit(p1))); // press hold (200 ms) times out while the button is held
        // The very next frame the ring is on the live hit: no easing.
        assert_eq!(h.ring(Some(world(p1))).unwrap(), (world(p1), false));
    }

    #[test]
    fn one_euro_steady_when_slow_and_quick_when_fast() {
        let mut f = OneEuro::new(1.0, 10.0);
        // 1 mm jitter at 90 Hz around a fixed point: output moves far less.
        let mut max_dev: f64 = 0.0;
        for i in 0..90 {
            let j = if i % 2 == 0 { 0.001 } else { -0.001 };
            let o = f.filter(i as f64 / 90.0, [j, 0.0]);
            if i > 10 {
                max_dev = max_dev.max(o[0].abs());
            }
        }
        assert!(max_dev < 0.0004, "jitter passes through: {max_dev}");
        // A 1 m/s sweep: lag after 100 ms is small.
        let mut f = OneEuro::new(1.0, 10.0);
        let mut o = [0.0; 2];
        for i in 0..=9 {
            let t = i as f64 / 90.0;
            o = f.filter(t, [t, 0.0]);
        }
        let lag = 0.1 - o[0];
        assert!(lag < 0.02, "fast move lags {lag} m");
    }
}
