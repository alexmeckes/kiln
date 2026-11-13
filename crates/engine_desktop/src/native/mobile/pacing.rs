//! Frame pacing (H2, H12, H17): a thin adapter over PX-16's `FramePacer`. It adds no rate,
//! hold or floor of its own; it maps the host's inputs (E1, touch, lifecycle, the game's hint,
//! UI motion) onto the pacer and its one rate back out as C4's `[r; 3]`.
use super::ffi::{EH_ENV_LOW_POWER, EhEnvironment};
use engine_core::TICK_HZ;
use engine_runtime::frame_pacer::{ActivityMode, FramePacer, Thermal};

pub(crate) enum FrameDecision {
    Render,
    Skip,
}

pub(crate) struct Pacing {
    pacer: FramePacer,
    /// The latest vsync `t`, so `policy` needs no clock argument.
    last_vsync_t: Option<f64>,
    /// `UiPaint.changed` of the previous rendered frame.
    prev_changed: bool,
}

impl Pacing {
    pub fn new() -> Self {
        Self {
            pacer: FramePacer::new(TICK_HZ as u32),
            last_vsync_t: None,
            prev_changed: false,
        }
    }
    /// H2: which vsyncs render.
    pub fn vsync(&mut self, t: f64) -> FrameDecision {
        self.last_vsync_t = Some(t);
        if self.pacer.vsync(t) {
            FrameDecision::Render
        } else {
            FrameDecision::Skip
        }
    }
    /// H7: the tick accumulator cap, in ticks.
    pub fn tick_cap(&self, t: f64) -> u32 {
        self.pacer.tick_cap(t)
    }
    /// H17 / C4: `[min, max, preferred]` Hz for `set_frame_rate`, all one rate; zeros mean no
    /// frames are needed.
    pub fn policy(&self) -> [f32; 3] {
        [self.pacer.preferred_rate(self.last_vsync_t.unwrap_or(0.)) as f32; 3]
    }
    /// H12: the rate in Hz (never 0 on a rendered frame).
    pub fn preferred_rate(&self, t: f64) -> u32 {
        self.pacer.preferred_rate(t)
    }
    /// The first touch requests the Active rate at once (C4).
    pub fn touch(&mut self, t: f64) {
        self.pacer.touch(t);
    }
    pub fn environment(&mut self, env: &EhEnvironment) {
        let thermal = match env.thermal {
            0 => Thermal::Nominal,
            1 => Thermal::Fair,
            2 => Thermal::Serious,
            _ => Thermal::Critical,
        };
        self.pacer
            .set_environment(env.flags & EH_ENV_LOW_POWER != 0, thermal);
    }
    /// Once per callback: the game's hint and, on a rendered frame, `UiPaint.changed`. UI motion
    /// is two consecutive rendered frames that changed; `None` (a Skip frame) changes nothing.
    pub fn observe(&mut self, t: f64, mode: ActivityMode, ui_changed: Option<bool>) {
        self.pacer.set_activity(mode);
        if let Some(changed) = ui_changed {
            self.pacer.set_animating(t, self.prev_changed && changed);
            self.prev_changed = changed;
        }
    }
    /// Any non-ACTIVE effective state (and no pending INACTIVE frame).
    pub fn set_suspended(&mut self, suspended: bool) {
        self.pacer.set_suspended(suspended);
    }
    /// From `quality.apply` (H12); feeds the rate once PX-17 lands.
    pub fn set_frame_cap(&mut self, fps: u32) {
        self.pacer.set_frame_cap(fps);
    }
    /// H7: the accumulator hit the cap.
    pub fn overloaded(&mut self) {
        self.pacer.overloaded();
    }
    pub fn report(&self) -> serde_json::Value {
        self.pacer.report()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f64 = 1. / 60.;

    fn rate(p: &Pacing) -> f32 {
        p.policy()[2]
    }
    /// Drives `n` vsyncs from `*t`, returning how many rendered.
    fn run(p: &mut Pacing, t: &mut f64, n: usize) -> usize {
        let mut renders = 0;
        for _ in 0..n {
            *t += DT;
            if matches!(p.vsync(*t), FrameDecision::Render) {
                renders += 1;
            }
        }
        renders
    }
    fn env(thermal: u32, flags: u32) -> EhEnvironment {
        EhEnvironment {
            thermal,
            flags,
            text_scale_percent: 100,
            reserved: 0,
        }
    }

    #[test]
    fn policy_is_one_rate_from_the_pacer() {
        let mut p = Pacing::new();
        let mut t = 0.;
        p.touch(t);
        run(&mut p, &mut t, 1);
        assert_eq!(p.policy(), [60.; 3]);
        run(&mut p, &mut t, 121);
        assert_eq!(p.policy(), [30.; 3]);
        run(&mut p, &mut t, 3600);
        assert_eq!(p.policy(), [20.; 3]);
    }

    #[test]
    fn environment_maps_ehthermal_and_low_power() {
        let mut p = Pacing::new();
        let mut t = 0.;
        run(&mut p, &mut t, 130);
        assert_eq!(rate(&p), 30.);
        p.environment(&env(2, 0));
        assert_eq!(rate(&p), 20.);
        p.environment(&env(1, 0));
        assert_eq!(rate(&p), 30.);
        p.environment(&env(0, EH_ENV_LOW_POWER));
        assert_eq!(rate(&p), 20.);
        p.environment(&env(0, 0));
        assert_eq!(rate(&p), 30.);
    }

    #[test]
    fn suspended_is_zero_and_skips() {
        let mut p = Pacing::new();
        let mut t = 0.;
        p.set_suspended(true);
        assert_eq!(p.policy(), [0.; 3]);
        assert_eq!(run(&mut p, &mut t, 10), 0);
        p.set_suspended(false);
        assert_eq!(run(&mut p, &mut t, 1), 1);
    }

    #[test]
    fn skip_pattern_at_thirty_on_sixty_hz_vsync() {
        let mut p = Pacing::new();
        let mut t = 0.;
        run(&mut p, &mut t, 130);
        assert_eq!(rate(&p), 30.);
        let mut pattern = Vec::new();
        for _ in 0..600 {
            pattern.push(run(&mut p, &mut t, 1));
        }
        assert_eq!(pattern.iter().sum::<usize>(), 300);
        assert!(pattern.windows(2).all(|w| w[0] != w[1]));
    }

    #[test]
    fn animation_needs_two_changed_frames() {
        let mut p = Pacing::new();
        let mut t = 0.;
        run(&mut p, &mut t, 130);
        for changed in [false, true, false, true, false] {
            run(&mut p, &mut t, 1);
            p.observe(t, ActivityMode::Auto, Some(changed));
            assert_eq!(rate(&p), 30.);
        }
        run(&mut p, &mut t, 1);
        p.observe(t, ActivityMode::Auto, Some(true));
        run(&mut p, &mut t, 1);
        p.observe(t, ActivityMode::Auto, Some(true));
        assert_eq!(rate(&p), 60.);
        // None frames change nothing; the 0.5 s hold then lapses.
        run(&mut p, &mut t, 1);
        p.observe(t, ActivityMode::Auto, None);
        assert_eq!(rate(&p), 60.);
        run(&mut p, &mut t, 40);
        assert_eq!(rate(&p), 30.);
    }
}
