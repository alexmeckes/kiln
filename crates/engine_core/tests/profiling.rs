#[path = "../examples/support/motion.rs"]
mod motion;

use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor};
use std::collections::BTreeMap;

fn engine() -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    let scene = motion::scene(&builder).unwrap();
    builder.build(scene, 17).unwrap()
}

#[test]
fn profiling_preserves_every_snapshot_checkpoint_and_restored_step() {
    let mut ordinary = engine();
    let mut measured = engine();
    let mut time = 100.;
    let mut clock = || {
        time += 0.25;
        time
    };
    for tick in 0..24 {
        ordinary.step(InputState::default()).unwrap();
        let (result, report) = measured.step_profiled(InputState::default(), &mut clock);
        result.unwrap();
        assert!(report.clock_valid);
        assert_eq!((report.tick_before, report.tick_after), (tick, tick + 1));
        assert_eq!(report.fault, None);
        assert_eq!(report.failed_phase, None);
        assert_eq!(report.systems.len(), 2);
        assert_eq!(report.systems[0].name, "z_motion.integrate");
        assert_eq!(report.systems[1].name, "a_motion.measure");
        assert!(
            report
                .phases
                .iter()
                .all(|sample| sample.duration_ms == 0.25)
        );
        assert!(
            report
                .systems
                .iter()
                .all(|sample| sample.duration_ms == 0.25)
        );
        assert_eq!(ordinary.snapshot().unwrap(), measured.snapshot().unwrap());
        assert_eq!(
            ordinary.checkpoint().unwrap(),
            measured.checkpoint().unwrap()
        );
    }
    let checkpoint = ordinary.checkpoint().unwrap();
    measured
        .step_profiled(InputState::default(), &mut clock)
        .0
        .unwrap();
    measured.restore(checkpoint).unwrap();
    ordinary.step(InputState::default()).unwrap();
    measured
        .step_profiled(InputState::default(), &mut clock)
        .0
        .unwrap();
    assert_eq!(ordinary.snapshot().unwrap(), measured.snapshot().unwrap());
}

#[test]
fn world_stages_only_sample_work_reached_by_full_validation() {
    use engine_core::{ProfileOptions, ValidationPolicy};
    let options = ProfileOptions {
        world_validation_stages: true,
        ..Default::default()
    };
    let mut measured = engine();
    let mut plain = engine();
    let mut now = 0.;
    let mut clock = || {
        now += 1.;
        now
    };
    let (result, tick) =
        measured.step_profiled_with_options(InputState::default(), &mut clock, options);
    result.unwrap();
    assert!(
        tick.world_validation_stages
            .iter()
            .map(|s| (s.name.as_str(), s.duration_ms))
            .eq(["invariants", "projection", "model", "resources"].map(|name| (name, 1.)))
    );
    let parent = tick
        .phases
        .iter()
        .find(|s| s.name == "world_validation")
        .unwrap();
    assert_eq!(parent.duration_ms, 9.);
    assert!(tick.restore_validators.is_empty());
    let (result, plain_tick) = plain.step_profiled(InputState::default(), &mut clock);
    result.unwrap();
    assert!(
        serde_json::to_value(plain_tick)
            .unwrap()
            .get("world_validation_stages")
            .is_none()
    );
    assert_eq!(plain.checkpoint().unwrap(), measured.checkpoint().unwrap());
    measured
        .set_validation_policy(ValidationPolicy::Periodic { every: 5 })
        .unwrap();
    let mut saw_partial = false;
    for _ in 0..5 {
        let (result, tick) =
            measured.step_profiled_with_options(InputState::default(), &mut clock, options);
        result.unwrap();
        if tick.world_validation_stages.is_empty() {
            assert_eq!(
                tick.phases
                    .iter()
                    .find(|s| s.name == "world_validation")
                    .unwrap()
                    .duration_ms,
                0.
            );
            saw_partial = true;
            break;
        }
    }
    assert!(saw_partial);
}

#[test]
fn world_validation_fault_keeps_its_stage_prefix_and_original_error() {
    use engine_core::ProfileOptions;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.bad_velocity").after("a_motion.measure"),
            |world, _| {
                let id = world.query::<motion::Velocity>().pop().unwrap();
                world.get_mut::<motion::Velocity>(&id).unwrap().per_second[0] = 101.;
                Ok(())
            },
        )
        .unwrap();
    let source = motion::scene(&builder).unwrap();
    let mut original = builder.clone().build(source.clone(), 17).unwrap();
    let mut measured = builder.build(source, 17).unwrap();
    let expected = original.step(InputState::default()).unwrap_err();
    let (result, tick) = measured.step_profiled_with_options(
        InputState::default(),
        &mut || 0.,
        ProfileOptions {
            world_validation_stages: true,
            ..Default::default()
        },
    );
    assert_eq!(result.unwrap_err(), expected);
    assert_eq!(tick.failed_phase.as_deref(), Some("world_validation"));
    assert_eq!(tick.tick_after, 0);
    assert!(
        tick.world_validation_stages
            .iter()
            .map(|s| (s.name.as_str(), s.duration_ms))
            .eq(["invariants", "projection", "model"].map(|name| (name, 0.)))
    );
}

#[test]
fn invalid_input_and_system_fault_report_attempts_without_advancing_twice() {
    let mut runtime = engine();
    let before = runtime.snapshot().unwrap();
    let (result, report) = runtime.step_profiled(
        InputState {
            actions: BTreeMap::from([("unknown".into(), 1.)]),
            messages: Vec::new(),
        },
        &mut || 1.,
    );
    assert!(result.is_err());
    assert_eq!(report.failed_phase.as_deref(), Some("input_admission"));
    assert!(report.systems.is_empty());
    assert_eq!(before, runtime.snapshot().unwrap());

    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("failure").after("a_motion.measure"),
            |_, _| Err("deliberate failure".into()),
        )
        .unwrap();
    let scene = motion::scene(&builder).unwrap();
    let mut failed = builder.build(scene, 17).unwrap();
    let (result, report) = failed.step_profiled(InputState::default(), &mut || 1.);
    assert_eq!(result.unwrap_err(), "failure: deliberate failure");
    assert_eq!(report.failed_phase.as_deref(), Some("failure"));
    assert_eq!(report.systems.len(), 3);
    assert_eq!(report.tick_after, 0);
    assert!(
        failed
            .step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}

#[test]
fn bad_clocks_invalidate_measurements_without_changing_gameplay() {
    let mut expected = engine();
    expected.step(InputState::default()).unwrap();
    for readings in [vec![f64::NAN], vec![f64::INFINITY], vec![2., 1., 0.]] {
        let mut runtime = engine();
        let mut values = readings.into_iter();
        let (result, report) =
            runtime.step_profiled(InputState::default(), &mut || values.next().unwrap_or(0.));
        result.unwrap();
        assert!(!report.clock_valid);
        assert!(report.total_ms.is_finite());
        assert!(
            report
                .phases
                .iter()
                .all(|value| value.duration_ms.is_finite())
        );
        assert_eq!(expected.snapshot().unwrap(), runtime.snapshot().unwrap());
    }
}

#[test]
fn validation_failure_reports_the_original_tick_commit_boundary() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    builder.add_restore_validator(|world| {
        if world.tick() == 0 {
            Ok(())
        } else {
            Err("deliberate restore invariant".into())
        }
    });
    let scene = motion::scene(&builder).unwrap();
    let mut plain = builder.clone().build(scene.clone(), 17).unwrap();
    let mut measured = builder.build(scene, 17).unwrap();
    let expected = plain.step(InputState::default());
    let (result, report) = measured.step_profiled(InputState::default(), &mut || 0.);
    assert_eq!(result, expected);
    assert_eq!(report.failed_phase.as_deref(), Some("restore_validation"));
    assert_eq!(
        report.tick_after, 1,
        "Restore invariants run after the tick increment"
    );
    assert!(
        !report
            .phases
            .iter()
            .any(|sample| sample.name == "presentation")
    );
    assert_eq!(plain.snapshot().unwrap(), measured.snapshot().unwrap());
}

#[test]
fn presentation_discontinuities_are_transient_and_restore_invalidates_history() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    builder
        .add_system(SystemDescriptor::new("teleport_hint"), |world, _| {
            world.mark_presentation_discontinuity();
            Ok(())
        })
        .unwrap();
    let scene = motion::scene(&builder).unwrap();
    let mut runtime = builder.build(scene, 17).unwrap();
    let checkpoint = runtime.checkpoint().unwrap();
    let initial = runtime.snapshot().unwrap();
    assert_eq!(runtime.world().presentation_epoch(), 0);
    runtime.step(InputState::default()).unwrap();
    assert_eq!(runtime.world().presentation_epoch(), 1);
    runtime.restore(checkpoint).unwrap();
    assert_eq!(runtime.world().presentation_epoch(), 2);
    assert_eq!(initial, runtime.snapshot().unwrap());
    assert_eq!(runtime.presentation(), runtime.presentation_ref());
}
