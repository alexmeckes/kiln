//! Browser frame pacer adapter (PX-16 web half): thin `wasm_bindgen` wrapper over
//! `engine_runtime::frame_pacer::FramePacer`.
//!
//! Adds no rate, hold, or floor of its own; maps browser inputs (user activity,
//! `document.hidden`, battery `low_power`, `engine.presentation_activity@1`, and
//! `GameHostUi` change detection) onto the shared Rust pacer. Uses the rendered-only
//! callback model described in `engine_runtime::frame_pacer`: skipped `requestAnimationFrame`
//! callbacks do not admit elapsed time, so rendered frames advance the fixed 60 Hz
//! simulation at exact parity capped by `tick_cap(t)`.
//!
//! EN-35 (EI-868): launch and every wake from suspended hold the pacer Active until
//! the first presented frame, and that frame counts as a touch so the 2 s touch hold
//! and 60 s Deep-idle clock start from it.
use crate::{WasmSimulation, error};
use engine_core::{EngineWorld, TICK_HZ};
use engine_features::presentation_activity::{self, ActivityMode};
use engine_runtime::frame_pacer::{FramePacer, Thermal};
use wasm_bindgen::prelude::*;

fn checked_time(t_s: f64) -> Result<f64, String> {
    if t_s.is_finite() {
        Ok(t_s)
    } else {
        Err("frame pacer timestamp must be finite".into())
    }
}

pub(crate) struct Core {
    pacer: FramePacer,
    /// `ui_changed` of the previous rendered frame.
    prev_changed: bool,
    /// EN-35: launched or woken, and nothing presented since; the pacer is held Active.
    awaiting_draw: bool,
    /// Last `set_suspended` value so only a wake (`true -> false`) arms `awaiting_draw`.
    suspended: bool,
}

impl Core {
    pub(crate) fn new() -> Self {
        Self {
            pacer: FramePacer::new(TICK_HZ),
            prev_changed: false,
            awaiting_draw: true,
            suspended: false,
        }
    }

    pub(crate) fn vsync(&mut self, t_s: f64) -> Result<bool, String> {
        let t = checked_time(t_s)?;
        Ok(self.pacer.vsync(t))
    }

    pub(crate) fn tick_cap(&self, t_s: f64) -> Result<u32, String> {
        let t = checked_time(t_s)?;
        Ok(self.pacer.tick_cap(t))
    }

    pub(crate) fn preferred_rate(&self, t_s: f64) -> Result<u32, String> {
        let t = checked_time(t_s)?;
        Ok(self.pacer.preferred_rate(t))
    }

    pub(crate) fn touch(&mut self, t_s: f64) -> Result<(), String> {
        let t = checked_time(t_s)?;
        self.pacer.touch(t);
        Ok(())
    }

    /// Browsers expose no thermal state API, so thermal is always `Thermal::Nominal`.
    pub(crate) fn set_environment(&mut self, low_power: bool) {
        self.pacer.set_environment(low_power, Thermal::Nominal);
    }

    /// EN-35: waking from suspended (`true -> false`) holds Active until the next presented frame.
    pub(crate) fn set_suspended(&mut self, suspended: bool) {
        if self.suspended && !suspended {
            self.awaiting_draw = true;
            self.pacer.set_activity(ActivityMode::Active);
        }
        self.suspended = suspended;
        self.pacer.set_suspended(suspended);
    }

    pub(crate) fn set_frame_cap(&mut self, fps: u32) {
        self.pacer.set_frame_cap(fps);
    }

    /// Once per callback: read the game's optional `engine.presentation_activity@1` hint and,
    /// on a rendered frame (`ui_changed = Some(changed)`), feed UI motion. Two consecutive
    /// rendered frames that changed assert animating; `None` (Skip or loading/early-return)
    /// leaves both `awaiting_draw` and `prev_changed` unchanged.
    pub(crate) fn observe_world(
        &mut self,
        t_s: f64,
        world: Option<&EngineWorld>,
        ui_changed: Option<bool>,
    ) -> Result<(), String> {
        let t = checked_time(t_s)?;
        let mode = world.map_or(ActivityMode::Auto, presentation_activity::mode);
        if self.awaiting_draw && ui_changed.is_some() {
            self.awaiting_draw = false;
            self.pacer.touch(t);
        }
        self.pacer.set_activity(if self.awaiting_draw {
            ActivityMode::Active
        } else {
            mode
        });
        if let Some(changed) = ui_changed {
            self.pacer.set_animating(t, self.prev_changed && changed);
            self.prev_changed = changed;
        }
        Ok(())
    }

    pub(crate) fn overloaded(&mut self) {
        self.pacer.overloaded();
    }

    pub(crate) fn report_json(&self) -> String {
        self.pacer.report().to_string()
    }
}

#[wasm_bindgen]
pub struct WasmFramePacer(Core);

impl Default for WasmFramePacer {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl WasmFramePacer {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self(Core::new())
    }

    pub fn vsync(&mut self, t_s: f64) -> Result<bool, JsValue> {
        self.0.vsync(t_s).map_err(error)
    }

    pub fn tick_cap(&self, t_s: f64) -> Result<u32, JsValue> {
        self.0.tick_cap(t_s).map_err(error)
    }

    pub fn preferred_rate(&self, t_s: f64) -> Result<u32, JsValue> {
        self.0.preferred_rate(t_s).map_err(error)
    }

    pub fn touch(&mut self, t_s: f64) -> Result<(), JsValue> {
        self.0.touch(t_s).map_err(error)
    }

    pub fn set_environment(&mut self, low_power: bool) {
        self.0.set_environment(low_power);
    }

    pub fn set_suspended(&mut self, suspended: bool) {
        self.0.set_suspended(suspended);
    }

    pub fn set_frame_cap(&mut self, fps: u32) {
        self.0.set_frame_cap(fps);
    }

    pub fn observe(
        &mut self,
        t_s: f64,
        simulation: &WasmSimulation,
        ui_changed: Option<bool>,
    ) -> Result<(), JsValue> {
        self.0
            .observe_world(
                t_s,
                Some(simulation.simulation().engine().world()),
                ui_changed,
            )
            .map_err(error)
    }

    pub fn observe_idle(&mut self, t_s: f64, ui_changed: Option<bool>) -> Result<(), JsValue> {
        self.0.observe_world(t_s, None, ui_changed).map_err(error)
    }

    pub fn overloaded(&mut self) {
        self.0.overloaded();
    }

    pub fn report_json(&self) -> String {
        self.0.report_json()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::EngineBuilder;
    use engine_features::presentation_activity::PresentationActivity;
    use engine_model::Scene;
    use serde_json::Value;
    use std::collections::BTreeMap;

    const DT: f64 = 1.0 / 60.0;

    fn empty_scene() -> Scene {
        Scene {
            schema_version: 1,
            id: "a1600000-0000-4000-8000-000000000001".into(),
            label: "Web frame pacer test".into(),
            entities: BTreeMap::new(),
        }
    }

    fn run(core: &mut Core, t: &mut f64, n: usize) -> usize {
        let mut renders = 0;
        for _ in 0..n {
            *t += DT;
            if core.vsync(*t).unwrap() {
                renders += 1;
            }
        }
        renders
    }

    #[test]
    fn active_idle_deep_idle_and_touch_wake_rates() {
        let mut core = Core::new();
        let mut t = 0.0;
        core.set_suspended(false);
        assert!(core.vsync(t).unwrap());
        core.observe_world(t, None, Some(false)).unwrap();
        assert_eq!(core.preferred_rate(t).unwrap(), 60);

        run(&mut core, &mut t, 130);
        assert_eq!(core.preferred_rate(t).unwrap(), 30);

        // At 30 Hz on 60 Hz vsync, renders and skips strictly alternate.
        let mut pattern = Vec::new();
        for _ in 0..60 {
            pattern.push(run(&mut core, &mut t, 1));
        }
        assert_eq!(pattern.iter().sum::<usize>(), 30);
        assert!(pattern.windows(2).all(|w| w[0] != w[1]));

        run(&mut core, &mut t, 3600);
        assert_eq!(core.preferred_rate(t).unwrap(), 20);

        // User activity wakes immediately to 60 Hz.
        core.touch(t).unwrap();
        assert_eq!(core.preferred_rate(t).unwrap(), 60);
    }

    #[test]
    fn ei868_arms_on_wake_and_releases_on_first_drawn_frame() {
        let mut core = Core::new();
        let mut t = 0.0;
        core.set_suspended(false);
        assert_eq!(core.preferred_rate(t).unwrap(), 60);

        let callback = |core: &mut Core, t: &mut f64, drew: Option<bool>| {
            run(core, t, 1);
            core.observe_world(*t, None, drew).unwrap();
            core.set_suspended(false);
        };

        // 5 s of non-presenting callbacks keep EN-35 armed at 60 Hz.
        while t < 5.0 {
            callback(&mut core, &mut t, None);
            assert_eq!(core.preferred_rate(t).unwrap(), 60, "at {t}");
        }

        // First presented frame releases awaiting_draw and counts as a touch.
        let drawn = t;
        callback(&mut core, &mut t, Some(false));
        while t < drawn + 2.0 {
            assert_eq!(core.preferred_rate(t).unwrap(), 60, "at {t}");
            callback(&mut core, &mut t, None);
        }
        while t < drawn + 2.05 {
            callback(&mut core, &mut t, None);
        }
        assert_eq!(core.preferred_rate(t).unwrap(), 30, "at {t}");

        // Suspend -> 0 Hz and skip; wake re-arms 60 Hz immediately.
        core.set_suspended(true);
        assert_eq!(core.preferred_rate(t).unwrap(), 0);
        assert_eq!(run(&mut core, &mut t, 5), 0);
        core.set_suspended(false);
        assert_eq!(core.preferred_rate(t).unwrap(), 60);
        assert_eq!(run(&mut core, &mut t, 1), 1);
    }

    #[test]
    fn low_power_and_frame_cap_and_overload_reporting() {
        let mut core = Core::new();
        let mut t = 0.0;
        core.set_suspended(false);
        core.observe_world(t, None, Some(false)).unwrap();
        run(&mut core, &mut t, 130);
        assert_eq!(core.preferred_rate(t).unwrap(), 30);

        core.set_environment(true);
        assert_eq!(core.preferred_rate(t).unwrap(), 20);
        core.set_environment(false);
        assert_eq!(core.preferred_rate(t).unwrap(), 30);

        core.touch(t).unwrap();
        assert_eq!(core.preferred_rate(t).unwrap(), 60);
        core.set_frame_cap(30);
        assert_eq!(core.preferred_rate(t).unwrap(), 30);
        core.set_frame_cap(60);
        assert_eq!(core.preferred_rate(t).unwrap(), 60);

        assert!(core.tick_cap(t).unwrap() >= 2);
        core.overloaded();
        let report: Value = serde_json::from_str(&core.report_json()).unwrap();
        assert_eq!(report["overloads"], 1);
    }

    #[test]
    fn observe_reads_presentation_activity_and_two_frame_ui_animation() {
        let mut builder = EngineBuilder::new();
        presentation_activity::register(&mut builder).unwrap();
        let mut engine = builder.build(empty_scene(), 1).unwrap();

        let mut core = Core::new();
        let mut t = 0.0;
        core.set_suspended(false);
        core.observe_world(t, Some(engine.world()), Some(false))
            .unwrap();
        run(&mut core, &mut t, 130);
        assert_eq!(core.preferred_rate(t).unwrap(), 30);

        // Single changed frames do not trigger animation hold; two consecutive ones do.
        for changed in [true, false, true, false] {
            run(&mut core, &mut t, 1);
            core.observe_world(t, Some(engine.world()), Some(changed))
                .unwrap();
            assert_eq!(core.preferred_rate(t).unwrap(), 30);
        }
        run(&mut core, &mut t, 1);
        core.observe_world(t, Some(engine.world()), Some(true))
            .unwrap();
        run(&mut core, &mut t, 1);
        core.observe_world(t, Some(engine.world()), Some(true))
            .unwrap();
        assert_eq!(core.preferred_rate(t).unwrap(), 60);

        // None frames preserve state until the 0.5 s animation hold lapses.
        run(&mut core, &mut t, 1);
        core.observe_world(t, Some(engine.world()), None).unwrap();
        assert_eq!(core.preferred_rate(t).unwrap(), 60);
        run(&mut core, &mut t, 40);
        assert_eq!(core.preferred_rate(t).unwrap(), 30);

        // Game hint ActivityMode::Active holds 60 Hz even while untouched.
        engine = engine
            .edited_candidate(|world| {
                world
                    .resource_mut::<PresentationActivity>()
                    .ok_or("registered")?
                    .mode = ActivityMode::Active;
                Ok(())
            })
            .unwrap();
        run(&mut core, &mut t, 1);
        core.observe_world(t, Some(engine.world()), Some(false))
            .unwrap();
        assert_eq!(core.preferred_rate(t).unwrap(), 60);

        // Game hint ActivityMode::Idle suppresses UI animation hold.
        engine = engine
            .edited_candidate(|world| {
                world
                    .resource_mut::<PresentationActivity>()
                    .ok_or("registered")?
                    .mode = ActivityMode::Idle;
                Ok(())
            })
            .unwrap();
        run(&mut core, &mut t, 1);
        core.observe_world(t, Some(engine.world()), Some(true))
            .unwrap();
        run(&mut core, &mut t, 1);
        core.observe_world(t, Some(engine.world()), Some(true))
            .unwrap();
        assert_eq!(core.preferred_rate(t).unwrap(), 30);
    }

    #[test]
    fn non_finite_timestamps_are_rejected() {
        let mut core = Core::new();
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(core.vsync(bad).is_err());
            assert!(core.tick_cap(bad).is_err());
            assert!(core.preferred_rate(bad).is_err());
            assert!(core.touch(bad).is_err());
            assert!(core.observe_world(bad, None, Some(false)).is_err());
        }
    }
}
