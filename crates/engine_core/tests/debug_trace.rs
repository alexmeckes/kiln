use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_model::Scene;
use std::collections::BTreeMap;
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000001".into(),
        label: "Trace".into(),
        entities: BTreeMap::new(),
    }
}
#[test]
fn tracing_preserves_state_and_attributes_only_emitted_events() {
    let make = || {
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("fixture.emit"), |w, _| {
            for _ in 0..300 {
                w.emit("signal", "", None, "observed");
            }
            Ok(())
        })
        .unwrap();
        b.build(scene(), 1).unwrap()
    };
    let mut plain = make();
    let mut observed = make();
    plain.step(InputState::default()).unwrap();
    let (result, trace) = observed.step_traced(InputState::default());
    result.unwrap();
    assert_eq!(plain.snapshot().unwrap(), observed.snapshot().unwrap());
    assert_eq!(trace[0].system, "fixture.emit");
    assert_eq!(trace[0].events.len(), 256);
    assert_eq!(trace[0].events_dropped, 44);
    let cp = observed.checkpoint().unwrap();
    observed.restore(cp).unwrap();
    assert_eq!(plain.snapshot().unwrap(), observed.snapshot().unwrap());
}
#[test]
fn failing_system_is_recorded_and_trace_is_not_checkpoint_state() {
    let mut b = EngineBuilder::new();
    b.add_system(SystemDescriptor::new("fixture.fail"), |w, _| {
        w.emit("before_failure", "", None, "observed");
        Err("intentional".into())
    })
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    let (result, trace) = e.step_traced(InputState::default());
    assert!(result.unwrap_err().contains("fixture.fail"));
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0].events.len(), 1);
    assert_eq!(trace[0].fault.as_deref(), Some("intentional"));
    assert!(e.checkpoint().is_err());
}
