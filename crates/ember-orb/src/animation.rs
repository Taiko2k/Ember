use crate::theme::{Profile, Theme};
use glam::Vec3;
use std::f64::consts::TAU;

/// The current agent activity. Listening levels are clamped to 0 through 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Listening {
        level: f32,
    },
    Thinking,
    Working,
    WaitingApproval,
    Done,
    Error,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Look {
    pub tint: Vec3,
    pub glow: f32,
    pub rim: f32,
    pub swirl: f32,
    pub ripple: f32,
    pub flow_speed: f32,
}

impl From<Profile> for Look {
    fn from(profile: Profile) -> Self {
        Self {
            tint: profile.color.0,
            glow: profile.glow,
            rim: profile.rim,
            swirl: profile.swirl,
            ripple: profile.ripple,
            flow_speed: profile.flow_speed,
        }
    }
}

impl Look {
    fn blend(self, to: Self, weight: f32) -> Self {
        let mix = |a, b| a + (b - a) * weight;
        Self {
            tint: self.tint.lerp(to.tint, weight),
            glow: mix(self.glow, to.glow),
            rim: mix(self.rim, to.rim),
            swirl: mix(self.swirl, to.swirl),
            ripple: mix(self.ripple, to.ripple),
            flow_speed: mix(self.flow_speed, to.flow_speed),
        }
    }
}

pub(crate) struct Animation {
    clock: Option<f64>,
    now: f64,
    entered: f64,
    blend_started: f64,
    from: Look,
    state: State,
    requested: State,
    voice: f32,
    pulse_slow: f64,
    pulse_fast: f64,
    breathing: f64,
    approval: f64,
    swirl: f64,
    ripple: f64,
    flow: [f64; 3],
}

impl Animation {
    pub fn new(theme: &Theme) -> Self {
        Self {
            clock: None,
            now: 0.0,
            entered: 0.0,
            blend_started: -theme.motion.transition_s,
            from: theme.state.idle.into(),
            state: State::Idle,
            requested: State::Idle,
            voice: 0.0,
            pulse_slow: 0.0,
            pulse_fast: 0.0,
            breathing: 0.0,
            approval: 0.0,
            swirl: 0.0,
            ripple: 0.0,
            flow: [0.0; 3],
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn set_state(&mut self, state: State, theme: &Theme) {
        let state = match state {
            State::Listening { level } => State::Listening {
                level: if level.is_finite() {
                    level.clamp(0.0, 1.0)
                } else {
                    0.0
                },
            },
            state => state,
        };
        if std::mem::discriminant(&state) != std::mem::discriminant(&self.requested) {
            self.switch(state, self.now, theme);
        } else if matches!(state, State::Listening { .. }) {
            self.state = state;
        }
        self.requested = state;
    }

    fn switch(&mut self, state: State, at: f64, theme: &Theme) {
        self.from = self.look_at(at, theme);
        self.blend_started = at;
        self.entered = at;
        self.state = state;
        self.pulse_slow = 0.0;
        self.pulse_fast = 0.0;
    }

    pub fn pulse(&mut self) {
        if self.state == State::Working {
            self.pulse_slow += 1.0;
            self.pulse_fast += 1.0;
        }
    }

    pub fn set_time(&mut self, seconds: f64, theme: &Theme) {
        if !seconds.is_finite() || self.clock.is_some_and(|clock| seconds < clock) {
            return;
        }
        let elapsed = self
            .clock
            .replace(seconds)
            .map_or(0.0, |clock| seconds - clock);
        if !elapsed.is_finite() {
            return;
        }
        let m = &theme.motion;
        let phase =
            |cycles: f64, period: f64| (cycles + (elapsed % period) / period).rem_euclid(1.0);
        self.breathing = phase(self.breathing, m.breathing_period_s);
        self.approval = phase(self.approval, m.approval_period_s);
        self.ripple = phase(self.ripple, m.ripple_period_s);
        for (position, speed) in self.flow.iter_mut().zip(m.flow_cells_per_s) {
            if speed != 0.0 {
                let period = 64.0 / speed.abs();
                *position = (*position + (elapsed % period) * speed).rem_euclid(64.0);
            }
        }
        let target = match self.state {
            State::Listening { level } => level,
            _ => 0.0,
        };
        self.voice = target + (self.voice - target) * (-elapsed / m.voice_response_s).exp() as f32;
        self.pulse_slow *= (-elapsed / m.tool_decay_s).exp();
        self.pulse_fast *= (-elapsed / m.tool_decay_s - elapsed / m.tool_attack_s).exp();
        let next = self.now + elapsed;
        let done_end = self.entered + m.done_attack_s + m.done_fade_s;
        if self.state == State::Done && next >= done_end {
            let split = done_end.max(self.now);
            self.advance_swirl(split - self.now, theme);
            self.now = split;
            // Anchor the automatic transition to the flash's end, even after skipped frames.
            self.switch(State::Idle, done_end, theme);
        }
        self.advance_swirl(next - self.now, theme);
        self.now = next;
    }

    pub fn change_theme(&mut self, old: &Theme) {
        self.from = self.look(old);
        self.blend_started = self.now;
    }

    pub fn look(&self, theme: &Theme) -> Look {
        self.look_at(self.now, theme)
    }

    fn profile(&self, theme: &Theme) -> Profile {
        let p = &theme.state;
        match self.state {
            State::Idle => p.idle,
            State::Listening { .. } => p.listening,
            State::Thinking => p.thinking,
            State::Working => p.working,
            State::WaitingApproval => p.waiting_approval,
            State::Done => p.done,
            State::Error => p.error,
        }
    }

    fn advance_swirl(&mut self, elapsed: f64, theme: &Theme) {
        let m = &theme.motion;
        let speed = f64::from(self.profile(theme).flow_speed);
        // Integrate the same smoothstep used by the look across this frame so
        // changing speeds preserves phase, even if the frame spans the blend.
        let integral = |at: f64| {
            let x = ((at - self.blend_started) / m.transition_s).clamp(0.0, 1.0);
            x - x * x * x * (1.0 - 0.5 * x)
        };
        let blend_time = m.transition_s * (integral(self.now + elapsed) - integral(self.now));
        let cycles = if speed == 0.0 {
            0.0
        } else {
            let period = m.swirl_period_s / speed;
            (elapsed % period) / period
        };
        let correction = blend_time * (f64::from(self.from.flow_speed) - speed) / m.swirl_period_s;
        self.swirl = (self.swirl + cycles + correction).rem_euclid(1.0);
    }

    fn look_at(&self, at: f64, theme: &Theme) -> Look {
        let r = &theme.response;
        let m = &theme.motion;
        let age = at - self.entered;
        let mut look = Look::from(self.profile(theme));
        let signal = |cycles| (1.0 - f64::cos(TAU * cycles)) as f32 * 0.5;
        match self.state {
            State::Idle => {
                let breath = signal(self.breathing);
                look.glow += breath * r.idle_breath_glow;
                look.rim += breath * r.idle_breath_rim;
            }
            State::Listening { .. } => {
                look.glow += self.voice * r.voice_glow;
                look.rim += self.voice * r.voice_rim;
                look.ripple += self.voice * r.voice_ripple;
            }
            State::Working => {
                let peak_time = m.tool_attack_s * (m.tool_decay_s / m.tool_attack_s).ln_1p();
                let peak =
                    (-peak_time / m.tool_decay_s).exp() * -(-peak_time / m.tool_attack_s).exp_m1();
                let pulses = ((self.pulse_slow - self.pulse_fast) / peak).max(0.0) as f32;
                // Leave headroom for overlapping tool calls without unbounded brightness.
                let strength = 1.25 * pulses / (1.0 + 0.25 * pulses);
                look.glow += strength * r.tool_glow;
                look.rim += strength * r.tool_rim;
                look.ripple += strength * r.tool_ripple;
            }
            State::WaitingApproval => {
                let breath = signal(self.approval);
                look.glow += breath * r.approval_glow;
                look.rim += breath * r.approval_rim;
            }
            State::Done => {
                let flash = smooth(age / m.done_attack_s)
                    * (1.0 - smooth((age - m.done_attack_s) / m.done_fade_s));
                look.glow += flash * r.done_glow;
                look.rim += flash * r.done_rim;
            }
            State::Error => {
                let flash = 1.0 - smooth(age / m.error_fade_s);
                look.glow += flash * r.error_glow;
                look.rim += flash * r.error_rim;
            }
            State::Thinking => {}
        }
        self.from
            .blend(look, smooth((at - self.blend_started) / m.transition_s))
    }

    pub fn phases(&self) -> (f32, [f32; 4]) {
        (
            (self.swirl * TAU) as f32,
            [
                self.flow[0] as f32,
                self.flow[1] as f32,
                self.flow[2] as f32,
                (self.ripple * TAU) as f32,
            ],
        )
    }
}

fn smooth(value: f64) -> f32 {
    let t = value.clamp(0.0, 1.0) as f32;
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interruption_and_repeated_levels_keep_the_transition_continuous() {
        let theme = Theme::from_toml("").unwrap();
        let mut a = Animation::new(&theme);
        a.set_time(400.0, &theme);
        a.set_state(State::Listening { level: 0.4 }, &theme);
        a.set_time(400.16, &theme);
        let midway = a.look(&theme);
        a.set_state(State::Listening { level: 1.0 }, &theme);
        assert_eq!(a.look(&theme).glow, midway.glow);
        a.set_state(State::Thinking, &theme);
        assert_eq!(a.look(&theme).glow, midway.glow);
        assert_eq!(a.look(&theme).tint, midway.tint);
        a.set_time(401.0, &theme);
        assert_eq!(a.look(&theme).swirl, theme.state.thinking.swirl);
    }

    #[test]
    fn working_pulses_overlap_and_done_expires_across_skipped_frames() {
        let theme = Theme::from_toml("").unwrap();
        let mut a = Animation::new(&theme);
        a.set_time(0.0, &theme);
        a.set_state(State::Working, &theme);
        a.set_time(0.4, &theme);
        let working = a.look(&theme).glow;
        a.pulse();
        a.set_time(0.5, &theme);
        let one = a.look(&theme).glow;
        assert!(one > working);
        a.pulse();
        a.set_time(0.6, &theme);
        assert!(a.look(&theme).glow > one);

        a.set_state(State::Done, &theme);
        a.set_time(0.87, &theme);
        assert!(a.look(&theme).glow > one);
        a.set_time(5.0, &theme);
        a.set_state(State::Done, &theme);
        assert_eq!(a.state(), State::Idle);
        assert_eq!(a.look(&theme).tint, theme.state.idle.color.0);
    }

    #[test]
    fn drift_keeps_its_phase_across_skipped_frames() {
        let theme = Theme::from_toml("[state.done]\nflow_speed = 0.7").unwrap();
        let make = || {
            let mut animation = Animation::new(&theme);
            animation.set_time(0.0, &theme);
            animation.set_state(State::Done, &theme);
            animation
        };
        let mut stepped = make();
        for frame in 1..=1800 {
            stepped.set_time(f64::from(frame) / 60.0, &theme);
        }
        let mut skipped = make();
        skipped.set_time(30.0, &theme);
        assert_eq!(stepped.state(), State::Idle);
        assert!((skipped.phases().0 - stepped.phases().0).abs() < 1e-6);
    }
}
