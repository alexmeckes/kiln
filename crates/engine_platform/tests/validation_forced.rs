//! PX-18b: under a periodic validation policy every step that makes something dispatchable
//! (a request, an effect, a desired-state change) runs complete-world validation before it
//! returns, through the `engine.platform@1` validation watermark (J8).
mod support;

use engine_core::{
    Engine, EngineWorld, ForcedValidation, SystemDescriptor, Transform, ValidationPolicy,
};
use support::*;

const CORRUPT: &str = "test.corrupt";

/// A valid transform at x = 13 is rejected only by this restore validator (Full-only state).
fn no_flag_13(world: &EngineWorld) -> Result<(), String> {
    if world
        .iter::<Transform>()
        .any(|(_, transform)| transform.translation[0] == 13.)
    {
        Err("Flag 13 is forbidden".into())
    } else {
        Ok(())
    }
}

fn engine(every: u32) -> Engine {
    let mut builder = support::builder(fixture_manifest());
    builder
        .register_action(CORRUPT, "Write a Full-only violation", 0., 1.)
        .unwrap();
    builder
        .add_system(SystemDescriptor::new("test.corrupt"), |world, tick| {
            if tick.input.action(CORRUPT) > 0. {
                let flag = Transform {
                    translation: [13., 0., 0.],
                    ..Transform::default()
                };
                world.insert(OWNER, flag)?;
            }
            Ok(())
        })
        .unwrap();
    builder.add_restore_validator(no_flag_13);
    let mut engine = builder.build(scene(), 1).unwrap();
    engine
        .set_validation_policy(ValidationPolicy::Periodic { every })
        .unwrap();
    open_session(&mut engine);
    engine
}

/// The J8 driver rule: `after_step` dispatches pending requests only after an `Ok` step.
#[derive(Default)]
struct Driver {
    dispatched: Vec<u64>,
}
impl Driver {
    fn after_step(&mut self, engine: &Engine, result: &Result<(), String>) {
        if result.is_err() {
            return;
        }
        let view = engine_platform::view(engine.world()).unwrap();
        for record in view.requests().filter(|record| record.pending()) {
            if !self.dispatched.contains(&record.id) {
                self.dispatched.push(record.id);
            }
        }
    }
}

#[test]
fn request_tick_validates_before_dispatch() {
    let mut engine = engine(600);
    let mut driver = Driver::default();
    // The same violation on a quiet step passes the component-local checks.
    let mut quiet = self::engine(600);
    let result = quiet.step(input(vec![], &[CORRUPT]));
    assert!(result.is_ok(), "only Full sees the violation");
    assert_eq!(platform(&quiet).requests.serial, 0);

    let tick = engine.tick();
    let result = engine.step(input(vec![], &["ask_ad", CORRUPT]));
    driver.after_step(&engine, &result);
    let error = result.unwrap_err();
    assert!(error.contains("Flag 13"), "{error}");
    assert_eq!(engine.tick(), tick + 1);
    let receipt = engine.validation_receipt();
    assert_eq!(
        receipt.last_reason,
        ForcedValidation::Watermark("engine.platform@1".into())
    );
    // The request exists in state but nothing is dispatchable: the step faulted and the
    // session refuses every later step and checkpoint.
    assert_eq!(platform(&engine).requests.serial, 1);
    assert!(driver.dispatched.is_empty());
    let later = engine.step(input(vec![], &[]));
    driver.after_step(&engine, &later);
    assert!(later.unwrap_err().contains("Session is faulted"));
    assert!(engine.checkpoint().is_err());
    assert!(driver.dispatched.is_empty());
}

#[test]
fn effect_and_desired_revision_force_full() {
    let mut engine = engine(600);
    let full_steps = |engine: &Engine| engine.validation_receipt().full_steps;
    let before = full_steps(&engine);
    step(&mut engine, vec![], &[]);
    assert_eq!(full_steps(&engine), before, "a quiet step is partial");
    let watermark = ForcedValidation::Watermark("engine.platform@1".into());
    for action in ["haptic", "props", "ask_ad"] {
        let before = full_steps(&engine);
        step(&mut engine, vec![], &[action]);
        assert_eq!(full_steps(&engine), before + 1, "{action}");
        assert_eq!(engine.validation_receipt().last_reason, watermark);
        let before = full_steps(&engine);
        step(&mut engine, vec![], &[]);
        assert_eq!(full_steps(&engine), before, "after {action}");
    }
    // Every inbound platform message forces Full too (F3).
    let before = full_steps(&engine);
    open_session(&mut engine);
    assert_eq!(full_steps(&engine), before + 1);
    // A violation on an effect step faults on that step.
    let result = engine.step(input(vec![], &["haptic", CORRUPT]));
    assert!(result.unwrap_err().contains("Flag 13"));
    assert_eq!(engine.validation_receipt().last_reason, watermark);
}
