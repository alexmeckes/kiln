//! Kernel tests: the release validation policy, its forced points and `tick_dirty`.
//! A unit-test module (`engine_core` has no `tests/it.rs`), run with `--lib`.
use super::*;
use crate::progress::{ProgressContract, ProgressResources};
use crate::typed_queries::{TypedQuery, Write};
use std::cell::{Cell, RefCell};

const A: &str = "a1800000-0000-4000-8000-000000000001";
const B: &str = "a1800000-0000-4000-8000-000000000002";
const C: &str = "a1800000-0000-4000-8000-000000000003";
const D: &str = "a1800000-0000-4000-8000-000000000004";
const MISSING: &str = "a1800000-0000-4000-8000-0000000000ff";
const NUM: &str = "test.num@1";
const LINK: &str = "test.link@1";
const MARK: &str = "test.mark@1";
const COUNTER: &str = "test.counter@1";
const OUTBOX: &str = "test.outbox@1";
const AUDIT: &str = "test.audit@1";
const CHANNEL: &str = "engine.test_host@1";
const PAUSE: &str = "test.pause";

#[derive(Component, Clone, Serialize, Deserialize)]
struct Num {
    x: f32,
}
/// A cross-entity reference only the scene validator (Full) checks; presentation never
/// reads it, so presentation cannot reject it first.
#[derive(Component, Clone, Serialize, Deserialize)]
struct Link {
    target: String,
}
/// Value 13 anywhere is rejected by a restore validator only (Full-only state).
#[derive(Component, Clone, Serialize, Deserialize)]
struct Mark(u32);
#[derive(Clone, Default, Serialize, Deserialize)]
struct Counter {
    n: u32,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Outbox {
    serial: u64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Audit {
    n: u32,
}

/// What the driver system and the host-channel handler do, by pre-increment world tick.
#[derive(Clone, Default)]
struct Plan {
    bad_link_at: Option<u64>,
    repair_link_at: Option<u64>,
    nan_at: Option<u64>,
    counter_bad_at: Option<u64>,
    bump_outbox_at: Option<u64>,
    bad_mark_at: Option<u64>,
    batch_at: Option<u64>,
    touch_counter: bool,
    move_every_step: bool,
    /// The host-channel handler (which runs on every step call, paused or not) writes the
    /// bad link at this call number.
    handler_bad_link_at_call: Option<u32>,
}
thread_local! {
    static PLAN: RefCell<Plan> = RefCell::new(Plan::default());
    static HANDLER_CALLS: Cell<u32> = const { Cell::new(0) };
    static COUNTER_CHECKS: Cell<u64> = const { Cell::new(0) };
    static AUDIT_CHECKS: Cell<u64> = const { Cell::new(0) };
}
fn set_plan(plan: Plan) {
    PLAN.with(|slot| *slot.borrow_mut() = plan);
    HANDLER_CALLS.with(|calls| calls.set(0));
}

fn driver(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    let plan = PLAN.with(|slot| slot.borrow().clone());
    let t = Some(ctx.tick);
    if plan.move_every_step {
        world.get_mut::<Num>(B).unwrap().x = ctx.tick as f32;
    }
    if plan.touch_counter {
        world.resource_mut::<Counter>().unwrap();
    }
    if plan.bad_link_at == t {
        world.get_mut::<Link>(A).unwrap().target = MISSING.into();
    }
    if plan.repair_link_at == t {
        world.get_mut::<Link>(A).unwrap().target = B.into();
    }
    if plan.nan_at == t {
        world.get_mut::<Num>(C).unwrap().x = f32::NAN;
    }
    if plan.counter_bad_at == t {
        world.resource_mut::<Counter>().unwrap().n = 5000;
    }
    if plan.bump_outbox_at == t {
        world.resource_mut::<Outbox>().unwrap().serial += 1;
    }
    if plan.bad_mark_at == t {
        world.get_mut::<Mark>(C).unwrap().0 = 13;
    }
    if plan.batch_at == t {
        world.apply_entity_batch(EntityBatch {
            spawn: BTreeMap::from([(D.to_owned(), entity(&[(NUM, json!({"x": 4.0}))]))]),
            replace: BTreeMap::new(),
            despawn: BTreeSet::new(),
        })?;
    }
    Ok(())
}
fn host(
    world: &mut EngineWorld,
    _: &host_channels::HostBoundary,
    _: &[InputMessage],
) -> Result<(), String> {
    let call = HANDLER_CALLS.with(|calls| {
        calls.set(calls.get() + 1);
        calls.get()
    });
    if PLAN.with(|slot| slot.borrow().handler_bad_link_at_call) == Some(call) {
        world.get_mut::<Link>(A).unwrap().target = MISSING.into();
    }
    Ok(())
}
fn links(scene: &Scene) -> Vec<engine_model::Diagnostic> {
    scene
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            let target = entity.components.get(LINK)?["target"].as_str()?;
            (!scene.entities.contains_key(target)).then(|| {
                engine_model::Diagnostic::new("test_link", id.as_str(), "Link target is missing")
            })
        })
        .collect()
}
fn no_mark_13(world: &EngineWorld) -> Result<(), String> {
    if world.iter::<Mark>().any(|(_, mark)| mark.0 == 13) {
        Err("Mark 13 is forbidden".into())
    } else {
        Ok(())
    }
}
fn validate_counter(counter: &Counter) -> Result<(), String> {
    COUNTER_CHECKS.with(|checks| checks.set(checks.get() + 1));
    if counter.n <= 1000 {
        Ok(())
    } else {
        Err("Counter out of range".into())
    }
}
fn validate_audit(_: &Audit) -> Result<(), String> {
    AUDIT_CHECKS.with(|checks| checks.set(checks.get() + 1));
    Ok(())
}
fn outbox_mark(world: &EngineWorld) -> [u64; 3] {
    [world.resource::<Outbox>().map_or(0, |o| o.serial), 0, 0]
}
fn capture(world: &EngineWorld) -> Result<Counter, String> {
    Ok(world.resource::<Counter>().cloned().unwrap_or_default())
}
fn resume(value: &Counter) -> Result<ProgressResources, String> {
    let mut resources = ProgressResources::new();
    resources.insert(COUNTER, value.clone())?;
    Ok(resources)
}

fn builder_with(watermark: bool) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.register_component::<Num>(NUM, json!({}), |n| {
        if n.x.is_finite() {
            Ok(())
        } else {
            Err("Num must be finite".into())
        }
    })
    .unwrap();
    b.register_component::<Link>(LINK, json!({}), |l| {
        if l.target.len() <= 64 {
            Ok(())
        } else {
            Err("Link target too long".into())
        }
    })
    .unwrap();
    b.register_component::<Mark>(MARK, json!({}), |_| Ok(()))
        .unwrap();
    b.model_registry_mut()
        .register_scene_validator("test.links", links)
        .unwrap();
    b.register_resource(COUNTER, Counter::default(), validate_counter)
        .unwrap();
    b.register_resource(OUTBOX, Outbox::default(), |_| Ok(()))
        .unwrap();
    b.register_resource(AUDIT, Audit::default(), validate_audit)
        .unwrap();
    b.enable_player_controls(PAUSE).unwrap();
    b.register_host_channel(CHANNEL, host).unwrap();
    b.register_progress(
        ProgressContract::new::<Counter>(
            "test.validation-policy",
            1,
            json!({"type": "object", "version": 1}),
            validate_counter,
            capture,
            resume,
        )
        .unwrap(),
    )
    .unwrap();
    b.add_system(SystemDescriptor::new("test.driver"), driver)
        .unwrap();
    b.add_restore_validator(no_mark_13);
    if watermark {
        b.register_validation_watermark(OUTBOX, outbox_mark)
            .unwrap();
    }
    b
}
fn entity(components: &[(&str, Value)]) -> EntityDef {
    let mut map = BTreeMap::from([(
        "engine.transform3d@1".to_owned(),
        json!(Transform::default()),
    )]);
    map.extend(components.iter().map(|(n, v)| ((*n).to_owned(), v.clone())));
    EntityDef {
        label: "Policy fixture".into(),
        parent: None,
        components: map,
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "a1800000-0000-4000-8000-000000000000".into(),
        label: "Validation policy".into(),
        entities: BTreeMap::from([
            (
                A.into(),
                entity(&[(NUM, json!({"x": 1.0})), (LINK, json!({"target": B}))]),
            ),
            (B.into(), entity(&[(NUM, json!({"x": 2.0}))])),
            (
                C.into(),
                entity(&[(NUM, json!({"x": 3.0})), (MARK, json!(0))]),
            ),
        ]),
    }
}
fn engine(policy: ValidationPolicy, plan: Plan) -> Engine {
    set_plan(plan);
    let mut engine = builder_with(true).build(scene(), 7).unwrap();
    engine.set_validation_policy(policy).unwrap();
    engine
}
fn periodic(every: u32) -> ValidationPolicy {
    ValidationPolicy::Periodic { every }
}
fn input(pause: bool, host_message: bool) -> InputState {
    InputState {
        actions: if pause {
            BTreeMap::from([(PAUSE.to_owned(), 1.)])
        } else {
            BTreeMap::new()
        },
        messages: if host_message {
            vec![InputMessage {
                channel: CHANNEL.into(),
                entity: host_channels::HOST_ENTITY.into(),
                payload: json!({}),
            }]
        } else {
            vec![]
        },
    }
}
fn step(engine: &mut Engine) -> Result<(), String> {
    engine.step(InputState::default())
}
/// Step until the first fault; returns the pre-step tick of the faulting step.
fn fault_tick(engine: &mut Engine, limit: u64) -> Option<u64> {
    for _ in 0..limit {
        let tick = engine.tick();
        if step(engine).is_err() {
            return Some(tick);
        }
    }
    None
}

#[test]
fn full_policy_faults_at_write_tick() {
    for every in [None, Some(1)] {
        let policy = every.map_or(ValidationPolicy::Full, periodic);
        let mut e = engine(
            policy,
            Plan {
                bad_link_at: Some(5),
                ..Plan::default()
            },
        );
        assert_eq!(fault_tick(&mut e, 20), Some(5));
        let receipt = e.validation_receipt();
        assert_eq!(receipt.partial_steps, 0);
        assert_eq!(receipt.full_steps, 6);
    }
}

#[test]
fn periodic_invalid_write_faults_by_next_full() {
    for every in [1_u64, 7, 60] {
        for k in [0_u64, 3, 6, 7, 13, 59, 61] {
            let mut e = engine(
                periodic(every as u32),
                Plan {
                    bad_link_at: Some(k),
                    move_every_step: true,
                    ..Plan::default()
                },
            );
            let expected = (k..).find(|t| (t + 1).is_multiple_of(every)).unwrap();
            assert!(expected < k + every); // at most k + N - 1
            assert_eq!(
                fault_tick(&mut e, 200),
                Some(expected),
                "every {every} k {k}"
            );
            let receipt = e.validation_receipt();
            assert_eq!(receipt.last_reason, ForcedValidation::Schedule);
            assert_eq!(receipt.last_full_tick, expected + 1);
            assert!(e.snapshot().unwrap().fault.is_some());
        }
    }
}

#[test]
fn periodic_fault_implies_full_fault_same_step() {
    let plans = [
        Plan {
            nan_at: Some(4),
            ..Plan::default()
        },
        Plan {
            counter_bad_at: Some(9),
            ..Plan::default()
        },
        Plan {
            bad_link_at: Some(2),
            ..Plan::default()
        },
        Plan {
            bad_mark_at: Some(11),
            move_every_step: true,
            ..Plan::default()
        },
        Plan {
            bad_link_at: Some(3),
            repair_link_at: Some(5),
            ..Plan::default()
        },
    ];
    for plan in plans {
        let full = fault_tick(&mut engine(ValidationPolicy::Full, plan.clone()), 100);
        let mut partial = engine(periodic(60), plan.clone());
        // A Periodic fault at k implies that Full rejects the world of step k (a fault
        // leaves the faulting step's writes in place), and Full never faults later.
        if let Some(at) = fault_tick(&mut partial, 100) {
            let full_rejects = partial.world.validate().is_err()
                || partial
                    .restore_validators
                    .iter()
                    .any(|validate| validate(&partial.world).is_err());
            assert!(full_rejects, "Full must reject the world of step {at}");
            assert!(full.is_some_and(|full| full <= at));
        }
    }
    // Component-local faults land on the same step under both policies.
    for plan in [
        Plan {
            nan_at: Some(4),
            ..Plan::default()
        },
        Plan {
            counter_bad_at: Some(9),
            touch_counter: true,
            ..Plan::default()
        },
    ] {
        assert_eq!(
            fault_tick(&mut engine(ValidationPolicy::Full, plan.clone()), 100),
            fault_tick(&mut engine(periodic(600), plan), 100)
        );
    }
}

#[test]
fn policy_survives_restore_pause_toggle_and_candidates() {
    let mut e = engine(
        periodic(7),
        Plan {
            move_every_step: true,
            ..Plan::default()
        },
    );
    let rising = |e: &mut Engine| {
        let before = e.validation_receipt().partial_steps;
        step(e).unwrap();
        step(e).unwrap();
        let receipt = e.validation_receipt();
        assert_eq!(receipt.policy, periodic(7));
        assert!(receipt.partial_steps > before);
    };
    rising(&mut e);
    let checkpoint = e.checkpoint().unwrap();
    e.restore(checkpoint.clone()).unwrap();
    assert_eq!(
        e.validation_receipt().last_reason,
        ForcedValidation::Restore
    );
    rising(&mut e);
    e = e.restored_candidate(checkpoint).unwrap();
    rising(&mut e);
    e = e.edited_candidate(|_| Ok(())).unwrap();
    rising(&mut e);
    e.replace_resources(BTreeMap::from([(COUNTER.to_owned(), json!({"n": 3}))]))
        .unwrap();
    rising(&mut e);
    e.set_player_paused(true).unwrap();
    rising(&mut e);
    e.set_player_paused(false).unwrap();
    rising(&mut e);
    // Mid-step toggle through admit_player_input (pause, release, resume, release).
    for pause in [true, false, true, false] {
        e.step(input(pause, false)).unwrap();
        assert_eq!(e.validation_policy(), periodic(7));
    }
    rising(&mut e);
    // Simulation::saved_candidate goes through restored_candidate; the receipt is never state.
    assert_eq!(
        e.checkpoint().unwrap().catalog_hash,
        builder_with(true).build(scene(), 7).unwrap().catalog_hash()
    );
}

#[test]
fn component_local_catches_nonfinite_at_write_tick() {
    let mut e = engine(
        periodic(600),
        Plan {
            nan_at: Some(3),
            ..Plan::default()
        },
    );
    assert_eq!(fault_tick(&mut e, 20), Some(3));
    let receipt = e.validation_receipt();
    assert_eq!(receipt.full_steps, 0);
    assert_eq!(receipt.partial_steps, 4);
}

#[test]
fn touched_resource_validator_runs_each_step() {
    let mut e = engine(
        periodic(600),
        Plan {
            touch_counter: true,
            ..Plan::default()
        },
    );
    step(&mut e).unwrap(); // the fresh world checks every value once
    for _ in 0..10 {
        let counter = COUNTER_CHECKS.with(Cell::get);
        let audit = AUDIT_CHECKS.with(Cell::get);
        step(&mut e).unwrap();
        assert_eq!(COUNTER_CHECKS.with(Cell::get), counter + 1);
        assert_eq!(
            AUDIT_CHECKS.with(Cell::get),
            audit,
            "untouched resources wait for Full"
        );
        assert!(e.last_component_check().resources.contains(&COUNTER.into()));
    }
    let mut e = engine(
        periodic(600),
        Plan {
            touch_counter: true,
            counter_bad_at: Some(6),
            ..Plan::default()
        },
    );
    assert_eq!(fault_tick(&mut e, 20), Some(6));
}

#[test]
fn watermark_change_forces_full_same_tick() {
    let mut e = engine(
        periodic(600),
        Plan {
            bump_outbox_at: Some(4),
            bad_link_at: Some(4),
            ..Plan::default()
        },
    );
    assert_eq!(fault_tick(&mut e, 20), Some(4));
    assert_eq!(
        e.validation_receipt().last_reason,
        ForcedValidation::Watermark(OUTBOX.into())
    );
    // The same corruption without the watermark change passes the component-local checks.
    let mut quiet = engine(
        periodic(600),
        Plan {
            bad_link_at: Some(4),
            ..Plan::default()
        },
    );
    assert_eq!(fault_tick(&mut quiet, 20), None);
    // A watermark-only step runs Full and the next one does not.
    let mut e = engine(
        periodic(600),
        Plan {
            bump_outbox_at: Some(2),
            ..Plan::default()
        },
    );
    for tick in 0..5 {
        step(&mut e).unwrap();
        let full = e.validation_receipt().full_steps;
        assert_eq!(full, u64::from(tick >= 2), "tick {tick}");
    }
}

#[test]
fn host_channel_message_forces_full() {
    let mut e = engine(
        periodic(600),
        Plan {
            bad_mark_at: Some(3),
            ..Plan::default()
        },
    );
    for _ in 0..3 {
        step(&mut e).unwrap();
    }
    let error = e.step(input(false, true)).unwrap_err();
    assert!(error.contains("Mark 13"), "{error}");
    assert_eq!(
        e.tick(),
        4,
        "restore validators run after the tick increment"
    );
    assert_eq!(
        e.validation_receipt().last_reason,
        ForcedValidation::HostMessage
    );
    // Without the message the restore-validator-only corruption is not seen yet.
    let mut quiet = engine(
        periodic(600),
        Plan {
            bad_mark_at: Some(3),
            ..Plan::default()
        },
    );
    assert_eq!(fault_tick(&mut quiet, 20), None);
}

#[test]
fn paused_steps_are_bounded_by_step_count() {
    for every in [2_u32, 7] {
        let mut e = engine(periodic(every), Plan::default());
        step(&mut e).unwrap();
        e.set_player_paused(true).unwrap();
        let tick = e.tick();
        let mut fulls = Vec::new();
        for call in 1..=30 {
            let before = e.validation_receipt().full_steps;
            step(&mut e).unwrap();
            let receipt = e.validation_receipt();
            assert!(receipt.skipped_since_full < every);
            if receipt.full_steps > before {
                assert_eq!(receipt.last_reason, ForcedValidation::Schedule);
                fulls.push(call);
            }
        }
        assert_eq!(e.tick(), tick, "paused steps never advance the tick");
        let expected: Vec<u32> = (1..=30)
            .filter(|call: &u32| call.is_multiple_of(every))
            .collect();
        assert_eq!(fulls, expected);
        // A paused write (host-channel handlers run on every call) faults within every - 1 calls.
        let mut e = engine(periodic(every), Plan::default());
        e.set_player_paused(true).unwrap();
        set_plan(Plan {
            handler_bad_link_at_call: Some(3),
            ..Plan::default()
        });
        let mut faulted = None;
        for call in 1..=40 {
            if step(&mut e).is_err() {
                faulted = Some(call);
                break;
            }
        }
        let faulted = faulted.expect("the paused write faults");
        assert!((3..=3 + every - 1).contains(&faulted), "{faulted}");
    }
}

#[test]
fn schedule_uses_absolute_tick_across_restore() {
    let full_ticks = |e: &mut Engine, steps: usize| {
        let mut ticks = Vec::new();
        for _ in 0..steps {
            let before = e.validation_receipt().full_steps;
            step(e).unwrap();
            if e.validation_receipt().full_steps > before {
                ticks.push(e.tick());
            }
        }
        ticks
    };
    let mut straight = engine(periodic(7), Plan::default());
    let mut restored = engine(periodic(7), Plan::default());
    full_ticks(&mut straight, 10);
    full_ticks(&mut restored, 10);
    let checkpoint = restored.checkpoint().unwrap();
    restored.restore(checkpoint).unwrap();
    assert_eq!(restored.tick(), 10);
    let expected = full_ticks(&mut straight, 20);
    assert_eq!(expected, vec![14, 21, 28]);
    assert_eq!(full_ticks(&mut restored, 20), expected);
}

#[test]
fn checkpoint_capture_and_restore_validate_under_periodic() {
    let mut e = engine(
        periodic(600),
        Plan {
            bad_link_at: Some(2),
            ..Plan::default()
        },
    );
    step(&mut e).unwrap();
    step(&mut e).unwrap();
    let valid = e.checkpoint().unwrap();
    step(&mut e).unwrap(); // the cross-entity write passes the component-local checks
    assert_eq!(e.validation_receipt().full_steps, 0);
    assert!(e.checkpoint().is_err());
    assert!(e.capture_progress("quick").is_err());
    // Restore validates whatever the policy.
    let mut corrupt = valid.clone();
    corrupt
        .scene
        .entities
        .get_mut(A)
        .unwrap()
        .components
        .insert(LINK.into(), json!({"target": MISSING}));
    corrupt.checksum = corrupt.digest().unwrap();
    let mut healthy = engine(periodic(600), Plan::default());
    assert!(healthy.restore(corrupt).is_err());
    healthy.restore(valid).unwrap();
    assert!(healthy.capture_progress("quick").is_ok());
}

#[test]
fn validate_full_faults_the_session() {
    let mut e = engine(
        periodic(600),
        Plan {
            bad_link_at: Some(1),
            ..Plan::default()
        },
    );
    step(&mut e).unwrap();
    let receipt = e.validate_full().unwrap();
    assert_eq!(receipt.last_reason, ForcedValidation::Explicit);
    assert_eq!(
        receipt.skipped_since_full, 1,
        "the step counter is not reset"
    );
    step(&mut e).unwrap();
    assert!(e.validate_full().is_err());
    assert!(e.snapshot().unwrap().fault.is_some());
    assert!(step(&mut e).unwrap_err().contains("Session is faulted"));
    assert!(e.validate_full().is_err());
}

#[test]
fn skipped_since_full_stays_below_every() {
    for every in [1_u32, 2, 7, 60] {
        let mut e = engine(
            periodic(every),
            Plan {
                move_every_step: true,
                touch_counter: true,
                ..Plan::default()
            },
        );
        for call in 0..200_u32 {
            let pause = call % 23 == 5 || call % 23 == 15;
            let message = call % 31 == 30;
            e.step(input(pause, message)).unwrap();
            assert!(e.validation_receipt().skipped_since_full < every);
        }
    }
}

#[test]
fn policy_changes_no_identity_hash_or_checkpoint_byte() {
    let plan = Plan {
        move_every_step: true,
        touch_counter: true,
        bump_outbox_at: Some(30),
        ..Plan::default()
    };
    let mut full = engine(ValidationPolicy::Full, plan.clone());
    let mut partial = engine(periodic(7), plan);
    assert_eq!(full.catalog_hash(), partial.catalog_hash());
    assert_eq!(full.catalog(), partial.catalog());
    // Watermarks are host configuration, not catalog identity (EI-004).
    assert_eq!(
        builder_with(false)
            .build(scene(), 7)
            .unwrap()
            .catalog_hash(),
        full.catalog_hash()
    );
    for tick in 1..=180 {
        step(&mut full).unwrap();
        step(&mut partial).unwrap();
        if tick % 60 == 0 {
            assert_eq!(
                full.snapshot().unwrap().state_hash,
                partial.snapshot().unwrap().state_hash
            );
            assert_eq!(
                serde_json::to_string(&full.checkpoint().unwrap()).unwrap(),
                serde_json::to_string(&partial.checkpoint().unwrap()).unwrap()
            );
            assert_eq!(full.presentation(), partial.presentation());
        }
    }
    assert!(partial.validation_receipt().partial_steps > 0);
}

#[test]
fn for_build_is_full_under_debug_assertions() {
    if cfg!(debug_assertions) {
        assert_eq!(ValidationPolicy::for_build(), ValidationPolicy::Full);
    } else {
        assert_eq!(ValidationPolicy::for_build(), periodic(300));
    }
    assert_eq!(ValidationPolicy::default(), ValidationPolicy::Full);
    assert_eq!(ValidationPolicy::parse("periodic:7"), Ok(periodic(7)));
    assert_eq!(ValidationPolicy::parse("full"), Ok(ValidationPolicy::Full));
    for bad in ["periodic:0", "periodic:601", "periodic", "sometimes"] {
        assert!(ValidationPolicy::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(
        serde_json::to_value(periodic(300)).unwrap(),
        json!({"periodic": 300})
    );
    assert_eq!(
        serde_json::to_value(ValidationPolicy::Full).unwrap(),
        json!("full")
    );
    assert!(serde_json::from_value::<ValidationPolicy>(json!({"periodic": 0})).is_err());
    assert!(serde_json::from_value::<ValidationPolicy>(json!({"periodic": 601})).is_err());
    let mut e = engine(ValidationPolicy::Full, Plan::default());
    assert!(e.set_validation_policy(periodic(0)).is_err());
    assert!(e.set_validation_policy(periodic(601)).is_err());
    // Watermark registration bounds.
    let mut b = EngineBuilder::new();
    for name in ["w1", "w2", "w3", "w4"] {
        b.register_validation_watermark(name, outbox_mark).unwrap();
    }
    assert!(b.register_validation_watermark("w5", outbox_mark).is_err());
    let mut b = EngineBuilder::new();
    b.register_validation_watermark("w1", outbox_mark).unwrap();
    assert!(b.register_validation_watermark("w1", outbox_mark).is_err());
    assert!(b.register_validation_watermark("", outbox_mark).is_err());
}

fn changed(e: &Engine) -> Vec<(String, String)> {
    e.world
        .changed_components()
        .map(|(id, name)| (id.to_owned(), name.to_owned()))
        .collect()
}

#[test]
fn tick_dirty_marks_get_mut_insert_remove_query_and_resource_mut() {
    let mut e = engine(periodic(600), Plan::default());
    assert!(e.world.world_swapped(), "a new world is entirely dirty");
    step(&mut e).unwrap();
    assert!(changed(&e).is_empty());
    let _ = e.world.get_mut::<Num>(A).unwrap(); // marked even without a value change
    assert_eq!(changed(&e), vec![(A.to_owned(), NUM.to_owned())]);
    e.world.insert(B, Mark(1)).unwrap();
    assert!(changed(&e).contains(&(B.to_owned(), MARK.to_owned())));
    assert!(e.world.remove_component::<Mark>(C).unwrap());
    assert_eq!(e.world.structural_changes().collect::<Vec<_>>(), vec![C]);
    let mut query = TypedQuery::<Write<Link>>::new();
    query.for_each(&mut e.world, |_, _| Ok(())).unwrap();
    assert!(changed(&e).contains(&(A.to_owned(), LINK.to_owned())));
    assert_eq!(e.world.touched_resources().count(), 0);
    e.world.resource_mut::<Counter>().unwrap();
    assert_eq!(
        e.world.touched_resources().collect::<Vec<_>>(),
        vec![COUNTER]
    );
    assert_eq!(
        e.world.changed_entities().collect::<Vec<_>>(),
        vec![A, B, C]
    );
    e.world.despawn(B).unwrap();
    assert!(e.world.structural_changes().any(|id| id == B));
    assert!(!e.world.changed_entities().any(|id| id == B));
}

#[test]
fn tick_dirty_after_entity_batch_commit_same_step_and_next_step() {
    let mut e = engine(
        periodic(600),
        Plan {
            batch_at: Some(2),
            ..Plan::default()
        },
    );
    step(&mut e).unwrap();
    step(&mut e).unwrap();
    assert!(!e.last_component_check().world_swapped);
    step(&mut e).unwrap(); // commits the batch: the ECS world is replaced
    let check = e.last_component_check().clone();
    assert!(check.world_swapped);
    assert_eq!(check.components, check.component_values);
    assert!(e.world.contains(D));
    step(&mut e).unwrap();
    let check = e.last_component_check();
    assert!(!check.world_swapped);
    assert_eq!(check.components, 0);
}

#[test]
fn tick_dirty_after_pause_toggle_mid_step() {
    let mut e = engine(periodic(600), Plan::default());
    step(&mut e).unwrap();
    step(&mut e).unwrap();
    assert!(!e.last_component_check().world_swapped);
    e.step(input(true, false)).unwrap(); // the toggle swaps in a candidate engine
    assert!(e.player_controls().unwrap().paused);
    let check = e.last_component_check().clone();
    assert!(check.world_swapped);
    assert_eq!(check.components, check.component_values);
    assert_eq!(e.validation_receipt().full_steps, 0);
    step(&mut e).unwrap();
    assert!(!e.last_component_check().world_swapped);
}

#[test]
fn tick_dirty_is_empty_after_a_boundary() {
    let mut e = engine(
        periodic(600),
        Plan {
            move_every_step: true,
            touch_counter: true,
            ..Plan::default()
        },
    );
    for _ in 0..3 {
        step(&mut e).unwrap();
        assert!(!e.world.world_swapped());
        assert_eq!(e.world.changed_components().count(), 0);
        assert_eq!(e.world.changed_entities().count(), 0);
        assert_eq!(e.world.structural_changes().count(), 0);
        assert_eq!(e.world.touched_resources().count(), 0);
    }
    // The step's own writes were seen before the boundary cleared them.
    let check = e.last_component_check();
    assert_eq!(check.components, 1);
    assert!(check.resources.contains(&COUNTER.to_owned()));
    assert!(!check.resources.contains(&AUDIT.to_owned()));
}

#[test]
fn prepared_scene_starts_independent_seeded_worlds_with_the_same_validation() {
    fn build_plan() -> EngineBuilder {
        let mut b = builder_with(true);
        b.add_startup_system(SystemDescriptor::new("test.seed"), |world, ctx| {
            assert_eq!(ctx.tick, 0);
            assert_eq!(world.tick(), 0);
            let seed = world.seed();
            assert_eq!(world.resource::<Counter>().unwrap().n, 0);
            assert_eq!(world.get::<Num>(A).unwrap().x, 1.);
            world.resource_mut::<Counter>().unwrap().n = (seed % 100) as u32;
            world.get_mut::<Num>(A).unwrap().x = (seed % 17) as f32;
            match seed {
                13 => world.get_mut::<Mark>(C).unwrap().0 = 13,
                14 => world.get_mut::<Link>(A).unwrap().target = MISSING.to_owned(),
                15 => return Err("seed-specific startup failure".to_owned()),
                _ => (),
            }
            Ok(())
        })
        .unwrap();
        b
    }
    set_plan(Plan {
        move_every_step: true,
        batch_at: Some(1),
        ..Plan::default()
    });
    let template = build_plan().prepare_scene(scene()).unwrap();
    for seed in [1, 13, 14, 15, 0, u64::from(u32::MAX), 1 << 32, 1] {
        let fresh = build_plan().build(scene(), seed);
        let prepared = template.build(seed);
        if matches!(seed, 13..=15) || seed > u64::from(u32::MAX) {
            assert_eq!(fresh.err().unwrap(), prepared.err().unwrap());
            continue;
        }
        let (mut fresh, mut prepared) = (fresh.unwrap(), prepared.unwrap());
        assert_eq!(fresh.catalog(), *prepared.catalog_ref());
        for tick in 0..=3 {
            assert_eq!(prepared.tick(), tick);
            assert_eq!(fresh.snapshot().unwrap(), prepared.snapshot().unwrap());
            assert_eq!(fresh.checkpoint().unwrap(), prepared.checkpoint().unwrap());
            assert_eq!(fresh.validation_receipt(), prepared.validation_receipt());
            let checkpoint = fresh.checkpoint().unwrap();
            let mut fork = template.restore_checkpoint(checkpoint.clone()).unwrap();
            assert_eq!(fork.checkpoint().unwrap(), checkpoint);
            let mut damaged = checkpoint;
            damaged.tick += 1;
            assert!(template.restore_checkpoint(damaged).is_err());
            fork.step(InputState::default()).unwrap();
            assert_eq!(prepared.tick(), tick);
            fresh.step(InputState::default()).unwrap();
            prepared.step(InputState::default()).unwrap();
            assert_eq!(fork.snapshot().unwrap(), fresh.snapshot().unwrap());
        }
    }
    let mut invalid = scene();
    invalid
        .entities
        .get_mut(A)
        .unwrap()
        .components
        .insert(LINK.into(), json!({"target": MISSING}));
    assert_eq!(
        build_plan().build(invalid.clone(), 1).err().unwrap(),
        build_plan().prepare_scene(invalid).err().unwrap()
    );
}
