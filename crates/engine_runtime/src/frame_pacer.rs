//! The frame pacer (PX-16): a pure state machine that decides which vsyncs render and
//! how many ticks a rendered frame may admit. It owns no clock (callers pass `t`, in
//! seconds), does no I/O and never changes the tick rate, so a tick-indexed input tape
//! gives the same checkpoints with pacing on or off. See "Frame pacer" in
//! `docs/mobile-hosts.md`.
//!
//! # Host hooks
//!
//! | Event | Android (MH-04a shell; MH-08 wires the Rust side) | iOS (interface only; shell in January) | Pacer call |
//! | --- | --- | --- | --- |
//! | vsync | `Choreographer.FrameCallback` posts every vsync at the panel rate; `frameTimeNanos / 1e9` | `CADisplayLink`, `targetTimestamp`, callbacks at about the requested range | `vsync(t)`, then `tick_cap(t)` for H7 |
//! | rate request (C4/H17) | `onFrameRate` → `Surface.setFrameRate(preferred, DEFAULT)` on API 30+, re-applied on `surfaceCreated`; all zero stops posting | `preferredFrameRateRange = CAFrameRateRange(r, r, r)`; all zero pauses the link | `preferred_rate(t)` (0 or 15..=60), sent as `(r, r, r)` |
//! | touch | `engine_host_touch` → `core.rs` touch | same | `touch(t)` |
//! | environment (E1) | `ThermalWatch` (AThermal mapped per E1), `ACTION_POWER_SAVE_MODE_CHANGED` | `thermalStateDidChangeNotification`, `NSProcessInfoPowerStateDidChange` | `set_environment(low_power, Thermal)` |
//! | effective state (L3) | lifecycle | lifecycle | `set_suspended(effective != Active)` |
//! | game hint, UI motion | world read at H17; `UiPaint.changed` | same | `set_activity(mode(world))`, `set_animating(t, changed)` |
//! | accumulator hit the cap | H7 | H7 | `overloaded()` |
//!
//! Both host models tick at 60 per second:
//! - **Every-callback** (Android, MH-08): each callback admits its own elapsed time and
//!   `vsync` decides only whether to draw.
//! - **Rendered-only** (an iOS display link at the requested range, or the browser's
//!   `requestAnimationFrame`): only a rendered callback admits time, the time since the
//!   last rendered callback capped at `tick_cap(t) / TICK_HZ`.
//!
//! At rate 0 Android posts no callbacks, so a host drives `set_suspended` from its
//! lifecycle path as well as once per frame.
use serde::Serialize;

pub use engine_features::presentation_activity::ActivityMode;

/// A touch keeps the pacer Active this long (C4).
pub const TOUCH_HOLD_S: f64 = 2.0;
/// UI motion keeps the pacer Active this long after the last `animating == true`.
pub const ANIMATION_HOLD_S: f64 = 0.5;
/// Deep idle after this long without a touch.
pub const DEEP_IDLE_AFTER_S: f64 = 60.0;
/// A callback this close before its due time still renders (vsync jitter).
pub const VSYNC_TOLERANCE_S: f64 = 0.002;
/// The lowest awake rate.
pub const MIN_AWAKE_FPS: u32 = 15;
/// The highest rate, on every panel.
pub const MAX_FPS: u32 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PacerState {
    Active,
    Idle,
    DeepIdle,
    Suspended,
}

/// The device thermal state; MH-08 maps `EH_THERMAL_*` 0..3 onto it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Thermal {
    #[default]
    Nominal,
    Fair,
    Serious,
    Critical,
}

#[derive(Clone, Debug)]
pub struct FramePacer {
    tick_hz: u32,
    cap: u32,
    mode: ActivityMode,
    low_power: bool,
    thermal: Thermal,
    suspended: bool,
    /// Set by `touch` (and by `new`); the next `vsync` stamps `last_touch` with its `t`.
    touch_pending: bool,
    last_touch: f64,
    /// The latest `t` seen by `vsync` or `touch`.
    latest: f64,
    animating_until: f64,
    /// The rate and state in effect at the last `vsync`.
    rate: u32,
    state: PacerState,
    next_due: Option<f64>,
    last_render: Option<f64>,
    renders: u64,
    skips: u64,
    overloads: u64,
}

impl FramePacer {
    /// Starts Active with cap 60: the first `vsync` counts as a touch at its `t`.
    pub fn new(tick_hz: u32) -> Self {
        Self {
            tick_hz,
            cap: MAX_FPS,
            mode: ActivityMode::Auto,
            low_power: false,
            thermal: Thermal::Nominal,
            suspended: false,
            touch_pending: true,
            last_touch: f64::NEG_INFINITY,
            latest: f64::NEG_INFINITY,
            animating_until: f64::NEG_INFINITY,
            rate: 0,
            state: PacerState::Active,
            next_due: None,
            last_render: None,
            renders: 0,
            skips: 0,
            overloads: 0,
        }
    }

    /// Any touch, key or pointer event. Active at once (C4); a stale `t` (for example
    /// `0.0` after a clock reset) is harmless because the next `vsync` stamps the touch.
    pub fn touch(&mut self, t: f64) {
        debug_assert!(t.is_finite());
        self.latest = self.latest.max(t);
        self.last_touch = self.latest;
        self.touch_pending = true;
    }

    pub fn set_activity(&mut self, mode: ActivityMode) {
        self.mode = mode;
    }

    /// `animating == true` at `t` keeps the pacer Active until `t + ANIMATION_HOLD_S`.
    pub fn set_animating(&mut self, t: f64, animating: bool) {
        debug_assert!(t.is_finite());
        if animating {
            self.animating_until = self.animating_until.max(t + ANIMATION_HOLD_S);
        }
    }

    pub fn set_environment(&mut self, low_power: bool, thermal: Thermal) {
        self.low_power = low_power;
        self.thermal = thermal;
    }

    /// Any non-ACTIVE effective state.
    pub fn set_suspended(&mut self, suspended: bool) {
        self.suspended = suspended;
    }

    /// The quality profile's frame cap (PX-17), clamped to `15..=60`.
    pub fn set_frame_cap(&mut self, fps: u32) {
        self.cap = fps.clamp(MIN_AWAKE_FPS, MAX_FPS);
    }

    pub fn state(&self, t: f64) -> PacerState {
        if self.suspended {
            return PacerState::Suspended;
        }
        let since_touch = t - self.last_touch;
        let animating = self.mode != ActivityMode::Idle && t < self.animating_until;
        if self.touch_pending
            || since_touch < TOUCH_HOLD_S
            || animating
            || self.mode == ActivityMode::Active
        {
            PacerState::Active
        } else if since_touch >= DEEP_IDLE_AFTER_S
            || self.low_power
            || self.thermal >= Thermal::Serious
        {
            PacerState::DeepIdle
        } else {
            PacerState::Idle
        }
    }

    fn rate_of(&self, state: PacerState) -> u32 {
        let base = match state {
            PacerState::Active => 60,
            PacerState::Idle => 30,
            PacerState::DeepIdle => 20,
            PacerState::Suspended => return 0,
        };
        base.min(self.cap).clamp(MIN_AWAKE_FPS, MAX_FPS)
    }

    /// 0 when suspended, otherwise `15..=60`.
    pub fn preferred_rate(&self, t: f64) -> u32 {
        self.rate_of(self.state(t))
    }

    /// Phase-locked: renders when `t >= next_due - VSYNC_TOLERANCE_S`, then
    /// `next_due += 1/rate`. A render more than one interval late, a higher rate or a
    /// backwards clock resyncs `next_due` to this callback; a lower rate counts from the
    /// last render.
    pub fn vsync(&mut self, t: f64) -> bool {
        debug_assert!(t.is_finite());
        if self.touch_pending {
            self.last_touch = self.last_touch.max(t);
            self.touch_pending = false;
        }
        self.latest = self.latest.max(t);
        self.state = self.state(t);
        let rate = self.rate_of(self.state);
        let previous = std::mem::replace(&mut self.rate, rate);
        if rate == 0 {
            self.next_due = None;
            self.skips += 1;
            return false;
        }
        let interval = 1.0 / f64::from(rate);
        if rate > previous || self.last_render.is_some_and(|last| t < last) {
            self.next_due = Some(t);
        } else if rate < previous {
            self.next_due = self.last_render.map(|last| last + interval);
        }
        let due = self.next_due.unwrap_or(t);
        if t < due - VSYNC_TOLERANCE_S {
            self.skips += 1;
            return false;
        }
        self.next_due = Some(if t - due > interval {
            t + interval
        } else {
            due + interval
        });
        self.last_render = Some(t);
        self.renders += 1;
        true
    }

    /// H7: `max(4, ceil(tick_hz / rate) + 2)` ticks; 4 when suspended.
    pub fn tick_cap(&self, t: f64) -> u32 {
        match self.preferred_rate(t) {
            0 => 4,
            rate => (self.tick_hz.div_ceil(rate) + 2).max(4),
        }
    }

    /// The host's accumulator hit the cap.
    pub fn overloaded(&mut self) {
        self.overloads += 1;
    }

    /// `{state, rate, renders, skips, overloads, last_touch_s}` as of the last `vsync`.
    pub fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "state": self.state,
            "rate": self.rate,
            "renders": self.renders,
            "skips": self.skips,
            "overloads": self.overloads,
            "last_touch_s": self.last_touch.is_finite().then_some(self.last_touch),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed ±0.8 ms jitter from a hand-written xorshift.
    struct Jitter(u64);
    impl Jitter {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) * 0.0008
        }
    }
    fn clocks() -> [Option<Jitter>; 2] {
        [None, Some(Jitter(0x9E37_79B9_7F4A_7C15))]
    }
    fn at(k: u64, hz: u64, jitter: &mut Option<Jitter>) -> f64 {
        k as f64 / hz as f64 + jitter.as_mut().map_or(0.0, Jitter::next)
    }
    /// Callbacks `k = from·hz..to·hz`; returns the renders at `t >= count_from`.
    fn run(
        pacer: &mut FramePacer,
        hz: u64,
        (from, to): (u64, u64),
        count_from: f64,
        jitter: &mut Option<Jitter>,
    ) -> u32 {
        let mut renders = 0;
        for k in from * hz..to * hz {
            let t = at(k, hz, jitter);
            if pacer.vsync(t) && t >= count_from {
                renders += 1;
            }
        }
        renders
    }
    use PacerState::*;

    #[test]
    fn state_table() {
        let mut p = FramePacer::new(60);
        assert_eq!(p.state(0.0), Active, "new starts Active");
        p.vsync(0.0);
        assert_eq!(p.state(1.99), Active, "touch < 2 s");
        assert_eq!(p.state(2.0), Idle);
        assert_eq!(p.state(59.9), Idle);
        assert_eq!(p.state(60.0), DeepIdle, "60 s without touch");

        p.set_animating(10.0, true);
        assert_eq!(p.state(10.49), Active, "animation hold");
        assert_eq!(p.state(10.5), Idle);
        p.set_animating(10.2, false);
        assert_eq!(p.state(10.49), Active, "false does not cut the hold");
        p.set_activity(ActivityMode::Idle);
        assert_eq!(
            p.state(10.1),
            Idle,
            "mode idle drops animation and its hold"
        );
        assert_eq!(p.state(1.0), Active, "mode idle keeps the touch cause");
        p.set_activity(ActivityMode::Active);
        assert_eq!(p.state(100.0), Active, "mode active");
        p.set_activity(ActivityMode::Auto);

        for (low_power, thermal, expected) in [
            (true, Thermal::Nominal, DeepIdle),
            (false, Thermal::Fair, Idle),
            (false, Thermal::Serious, DeepIdle),
            (false, Thermal::Critical, DeepIdle),
        ] {
            p.set_environment(low_power, thermal);
            assert_eq!(p.state(20.0), expected, "{low_power} {thermal:?}");
            assert_eq!(
                p.state(1.0),
                Active,
                "a touch beats {low_power} {thermal:?}"
            );
        }
        p.set_environment(false, Thermal::Nominal);

        p.touch(30.0);
        assert_eq!(p.state(30.0), Active);
        p.set_suspended(true);
        assert_eq!(
            p.state(30.0),
            Suspended,
            "suspended overrides a fresh touch"
        );
        p.set_suspended(false);
    }

    #[test]
    fn stale_touch_is_stamped_by_the_next_vsync() {
        let mut p = FramePacer::new(60);
        run(&mut p, 60, (0, 120), 0.0, &mut None);
        assert_eq!(p.state(120.0), DeepIdle);
        p.touch(0.0);
        assert_eq!(p.state(120.0), Active, "Active at once");
        assert_eq!(p.preferred_rate(120.0), 60);
        let t = 120.0 + 1.0 / 60.0;
        p.vsync(t);
        assert_eq!(p.state(t + 1.99), Active);
        assert_eq!(p.state(t + 2.01), Idle);
    }

    #[test]
    fn rates_and_caps() {
        let mut p = FramePacer::new(60);
        p.vsync(0.0);
        p.set_activity(ActivityMode::Active);
        p.set_frame_cap(10);
        assert_eq!(p.preferred_rate(5.0), 15);
        p.set_frame_cap(90);
        assert_eq!(p.preferred_rate(5.0), 60);
        p.set_activity(ActivityMode::Auto);
        p.set_environment(true, Thermal::Nominal);
        p.set_frame_cap(15);
        assert_eq!(p.preferred_rate(5.0), 15, "cap 15 holds in Deep idle");
        for cap in [0, 10, 15, 20, 25, 30, 45, 60, 120] {
            p.set_frame_cap(cap);
            for low_power in [false, true] {
                p.set_environment(low_power, Thermal::Nominal);
                for suspended in [false, true] {
                    p.set_suspended(suspended);
                    for t in [1.0, 5.0, 100.0] {
                        let rate = p.preferred_rate(t);
                        assert!(rate == 0 || (15..=60).contains(&rate), "{rate}");
                    }
                }
            }
        }
        let mut p = FramePacer::new(60);
        p.vsync(0.0);
        assert_eq!(p.preferred_rate(10.0), 30);
        p.touch(10.0);
        assert_eq!(p.preferred_rate(10.0), 60, "a touch requests 60 at once");
    }

    #[test]
    fn tick_cap_follows_the_rate() {
        let mut p = FramePacer::new(60);
        p.vsync(0.0);
        p.set_activity(ActivityMode::Active);
        assert_eq!(p.tick_cap(5.0), 4);
        p.set_activity(ActivityMode::Auto);
        assert_eq!(p.tick_cap(5.0), 4);
        p.set_environment(true, Thermal::Nominal);
        assert_eq!(p.tick_cap(5.0), 5);
        p.set_frame_cap(15);
        assert_eq!(p.tick_cap(5.0), 6);
        p.set_suspended(true);
        assert_eq!(p.tick_cap(5.0), 4);
    }

    #[test]
    fn render_counts_over_ten_seconds() {
        let force = |p: &mut FramePacer, rate: u32| match rate {
            60 => p.set_activity(ActivityMode::Active),
            30 => {}
            20 => p.set_environment(true, Thermal::Nominal),
            15 => p.set_frame_cap(15),
            _ => unreachable!(),
        };
        let cases: [(u64, &[u32]); 4] = [
            (60, &[60, 30, 20, 15]),
            (90, &[60, 30, 20, 15]),
            (120, &[60, 30]),
            (30, &[30]),
        ];
        for (hz, rates) in cases {
            for &rate in rates {
                for mut jitter in clocks() {
                    let mut p = FramePacer::new(60);
                    force(&mut p, rate);
                    let renders = run(&mut p, hz, (0, 12), 2.0, &mut jitter);
                    let expected = 10 * rate.min(hz as u32);
                    assert!(
                        renders.abs_diff(expected) <= 1,
                        "hz {hz} rate {rate} jitter {}: {renders} renders, expected {expected}",
                        jitter.is_some()
                    );
                }
            }
        }
    }

    #[test]
    fn rate_changes_and_the_clock() {
        for mut jitter in clocks() {
            // A touch in Idle renders the next callback.
            let mut p = FramePacer::new(60);
            run(&mut p, 60, (0, 5), 0.0, &mut jitter);
            let mut k = 300;
            while !p.vsync(at(k, 60, &mut jitter)) {
                k += 1;
            }
            let t = at(k + 1, 60, &mut jitter);
            assert!(
                !p.clone().vsync(t),
                "Idle skips this callback without the touch"
            );
            p.touch(t);
            assert!(p.vsync(t), "the touch renders the next callback");

            // After a 3 s gap the first callback renders, then one interval later, not a burst.
            let mut p = FramePacer::new(60);
            run(&mut p, 60, (0, 5), 0.0, &mut jitter);
            let resume: Vec<bool> = (480..486)
                .map(|k| p.vsync(at(k, 60, &mut jitter)))
                .collect();
            assert_eq!(resume, [true, false, true, false, true, false]);
        }
        // A backwards clock renders and resyncs.
        let mut p = FramePacer::new(60);
        run(&mut p, 60, (0, 5), 0.0, &mut None);
        assert!(p.vsync(3.0), "backwards t renders");
        assert!(!p.vsync(3.0 + 1.0 / 60.0));
        assert!(p.vsync(3.0 + 2.0 / 60.0), "and resyncs to it");
        // Suspended renders nothing, and the first callback after it renders.
        p.set_suspended(true);
        assert_eq!(run(&mut p, 60, (6, 10), 0.0, &mut None), 0);
        assert_eq!(p.preferred_rate(10.0), 0);
        p.set_suspended(false);
        assert!(p.vsync(10.0));
    }

    #[test]
    fn report_counts_a_scripted_run() {
        let mut p = FramePacer::new(60);
        run(&mut p, 60, (0, 4), 0.0, &mut None);
        p.overloaded();
        assert_eq!(
            p.report(),
            serde_json::json!({
                "state": "idle", "rate": 30, "renders": 120 + 60, "skips": 60,
                "overloads": 1, "last_touch_s": 0.0,
            })
        );
        p.set_environment(true, Thermal::Serious);
        p.vsync(4.0);
        assert_eq!(p.report()["state"], "deep_idle");
        p.set_suspended(true);
        p.vsync(5.0);
        assert_eq!(p.report()["state"], "suspended");
        assert_eq!(p.report()["rate"], 0);
    }
}
