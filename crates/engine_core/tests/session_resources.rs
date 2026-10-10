use engine_core::{EngineBuilder, EngineWorld, ResourceScope, SystemDescriptor, TickContext};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

const PROGRESS: &str = "fixture.progress@1";
const VISIT: &str = "fixture.visit@1";
const LIMITS: &str = "fixture.limits@1";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    points: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Visit {
    observed_points: u32,
    startups: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Limits {
    maximum: u32,
}
fn scene(id: u32) -> Scene {
    Scene {
        schema_version: 1,
        id: format!("e0000000-0000-4000-8000-{id:012x}"),
        label: format!("Scene {id}"),
        entities: BTreeMap::new(),
    }
}
fn startup(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let points = world.resource::<Progress>().unwrap().points;
    let visit = world.resource_mut::<Visit>().unwrap();
    visit.observed_points = points;
    visit.startups += 1;
    Ok(())
}
fn builder(session: bool) -> EngineBuilder {
    fn valid(progress: &Progress) -> Result<(), String> {
        if progress.points <= 100 {
            Ok(())
        } else {
            Err("Points cannot exceed 100".into())
        }
    }
    let mut builder = EngineBuilder::new();
    if session {
        builder
            .register_session_resource(PROGRESS, Progress { points: 3 }, valid)
            .unwrap();
    } else {
        builder
            .register_resource(PROGRESS, Progress { points: 3 }, valid)
            .unwrap();
    }
    builder
        .register_resource(
            VISIT,
            Visit {
                observed_points: 0,
                startups: 0,
            },
            |_| Ok(()),
        )
        .unwrap();
    builder
        .register_resource(LIMITS, Limits { maximum: 10 }, |_| Ok(()))
        .unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("fixture.observe"), startup)
        .unwrap();
    builder.add_restore_validator(|world| {
        if world.resource::<Progress>().unwrap().points
            > world.resource::<Limits>().unwrap().maximum
        {
            Err("Progress exceeds this scene's limit".into())
        } else {
            Ok(())
        }
    });
    builder
}
fn values(entries: &[(&str, Value)]) -> BTreeMap<String, Value> {
    entries
        .iter()
        .map(|(name, value)| ((*name).into(), value.clone()))
        .collect()
}

#[test]
fn declared_scope_is_discoverable_and_changes_checkpoint_catalog_identity() {
    let session_builder = builder(true);
    assert_eq!(
        session_builder.resource_scope(PROGRESS),
        Some(ResourceScope::Session)
    );
    assert_eq!(
        session_builder.resource_scope(VISIT),
        Some(ResourceScope::Scene)
    );
    assert_eq!(session_builder.resource_scope("missing"), None);
    assert_eq!(
        session_builder.catalog()["resources"][PROGRESS]["scope"],
        "session"
    );
    assert_eq!(
        session_builder.catalog()["resources"][VISIT]["scope"],
        "scene"
    );
    let original = session_builder.build(scene(1), 7).unwrap();
    let mut changed_scope = builder(false).build(scene(1), 7).unwrap();
    assert!(
        changed_scope
            .restore(original.checkpoint().unwrap())
            .is_err()
    );
}

#[test]
fn transfer_is_visible_during_startup_and_scene_local_state_is_fresh() {
    let mut first = builder(true).build(scene(1), 7).unwrap();
    first
        .replace_resources(values(&[
            (PROGRESS, json!({"points":8})),
            (VISIT, json!({"observed_points":3,"startups":99})),
        ]))
        .unwrap();
    let transferred = first
        .world()
        .resource_values_with_scope(ResourceScope::Session)
        .unwrap();
    assert_eq!(transferred, values(&[(PROGRESS, json!({"points":8}))]));
    let second = builder(true)
        .build_with_resources(scene(2), 8, transferred)
        .unwrap();
    let observed = second.world().resource::<Visit>().unwrap();
    assert_eq!(observed.observed_points, 8);
    assert_eq!(observed.startups, 1);
    assert_eq!(second.tick(), 0);
    assert_eq!(first.world().resource::<Visit>().unwrap().startups, 99);
    let checkpoint = second.checkpoint().unwrap();
    assert!(
        builder(true)
            .build(scene(1), 8)
            .unwrap()
            .restore(checkpoint)
            .is_err()
    );
}

#[test]
fn all_injected_values_are_validated_before_any_startup_callback() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    for invalid in [
        values(&[(PROGRESS, json!({"points":8})), ("zz_unknown", json!({}))]),
        values(&[(PROGRESS, json!({"points":101}))]),
        values(&[(PROGRESS, json!({"points":"eight"}))]),
        values(&[(PROGRESS, json!({"points":8,"typo":1}))]),
        values(&[(PROGRESS, json!({"points":9_007_199_254_740_992_u64}))]),
    ] {
        let mut builder = builder(true);
        builder
            .add_startup_system(SystemDescriptor::new("fixture.count"), |_, _| {
                CALLS.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
        assert!(builder.build_with_resources(scene(1), 7, invalid).is_err());
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn returned_replacement_errors_restore_resources_presentation_and_checkpoint() {
    let mut engine = builder(true).build(scene(1), 7).unwrap();
    let original = engine.checkpoint().unwrap();
    let observed = engine.snapshot().unwrap();
    for invalid in [
        values(&[(PROGRESS, json!({"points":8})), ("zz_unknown", json!({}))]),
        values(&[(PROGRESS, json!({"points":101}))]),
        values(&[(PROGRESS, json!({"points":20}))]),
        values(&[
            (PROGRESS, json!({"points":8})),
            (LIMITS, json!({"maximum":7})),
        ]),
    ] {
        assert!(engine.replace_resources(invalid).is_err());
        assert_eq!(engine.checkpoint().unwrap(), original);
        assert_eq!(engine.snapshot().unwrap(), observed);
    }
    // Validate the whole replacement set, not intermediate map insertion order.
    engine
        .replace_resources(values(&[
            (PROGRESS, json!({"points":20})),
            (LIMITS, json!({"maximum":30})),
        ]))
        .unwrap();
    assert_eq!(engine.world().resource::<Progress>().unwrap().points, 20);
    assert_eq!(engine.world().resource::<Limits>().unwrap().maximum, 30);
    let checkpoint = engine.checkpoint().unwrap();
    let mut restored = builder(true).build(scene(1), 7).unwrap();
    restored.restore(checkpoint).unwrap();
    assert_eq!(restored.snapshot().unwrap(), engine.snapshot().unwrap());
}

#[test]
fn replacement_does_not_recover_or_mutate_a_quarantined_world() {
    let mut builder = builder(true);
    builder
        .add_system(SystemDescriptor::new("fixture.fail"), |_, _| {
            Err("Fault fixture".into())
        })
        .unwrap();
    let mut engine = builder.build(scene(1), 7).unwrap();
    assert!(engine.step(Default::default()).is_err());
    let original = engine.snapshot().unwrap();
    assert!(
        engine
            .replace_resources(values(&[(PROGRESS, json!({"points":8}))]))
            .is_err()
    );
    assert_eq!(engine.snapshot().unwrap(), original);
}

#[test]
fn builder_restore_skips_startup_and_keeps_complete_checkpoint_admission() {
    static STARTUPS: AtomicUsize = AtomicUsize::new(0);
    let mut builder = builder(true);
    builder
        .add_startup_system(SystemDescriptor::new("fixture.side_effect"), |_, _| {
            STARTUPS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    builder.add_restore_validator(|world| {
        if world.resource::<Visit>().unwrap().startups == 0 {
            return Err("Uninitialized backend fixture".into());
        }
        Ok(())
    });
    let original = builder.clone().build(scene(1), 7).unwrap();
    assert_eq!(STARTUPS.load(Ordering::SeqCst), 1);
    let checkpoint = original.checkpoint().unwrap();
    let restored = builder
        .clone()
        .restore_checkpoint(scene(1), checkpoint.clone())
        .unwrap();
    assert_eq!(restored.snapshot().unwrap(), original.snapshot().unwrap());
    assert_eq!(STARTUPS.load(Ordering::SeqCst), 1);

    let resign = |checkpoint: &mut engine_core::Checkpoint| {
        checkpoint.checksum = engine_core::canonical_hash(&(
            checkpoint.format,
            &checkpoint.engine,
            &checkpoint.catalog_hash,
            &checkpoint.scene_revision,
            checkpoint.tick,
            checkpoint.seed,
            &checkpoint.scene,
            &checkpoint.resources,
            &checkpoint.events,
        ))
        .unwrap();
    };
    for invalid in [
        "checksum",
        "catalog",
        "scene_revision",
        "scene_identity",
        "resource_catalog",
        "typed_resource",
        "world_validator",
        "seed",
    ] {
        let mut invalid_checkpoint = checkpoint.clone();
        match invalid {
            "checksum" => invalid_checkpoint.checksum = "0".repeat(64),
            "catalog" => invalid_checkpoint.catalog_hash = "0".repeat(64),
            "scene_revision" => invalid_checkpoint.scene_revision = "0".repeat(64),
            "scene_identity" => invalid_checkpoint.scene.id = scene(2).id,
            "resource_catalog" => {
                invalid_checkpoint.resources.remove(VISIT);
            }
            "typed_resource" => {
                invalid_checkpoint
                    .resources
                    .insert(PROGRESS.into(), json!({"points":101}));
            }
            "world_validator" => {
                invalid_checkpoint
                    .resources
                    .insert(VISIT.into(), json!({"observed_points":0,"startups":0}));
            }
            "seed" => invalid_checkpoint.seed = u32::MAX as u64 + 1,
            _ => unreachable!(),
        }
        if invalid != "checksum" {
            resign(&mut invalid_checkpoint);
        }
        assert!(
            builder
                .clone()
                .restore_checkpoint(scene(1), invalid_checkpoint)
                .is_err(),
            "{invalid}"
        );
        assert_eq!(STARTUPS.load(Ordering::SeqCst), 1, "{invalid} ran startup");
    }
    assert!(builder.restore_checkpoint(scene(2), checkpoint).is_err());
    assert_eq!(STARTUPS.load(Ordering::SeqCst), 1);
}

#[test]
fn candidate_reconciliation_is_ordered_clock_preserving_and_atomic_on_failure() {
    let mut b = builder(true);
    b.add_reconcile_system(
        SystemDescriptor::new("fixture.reconcile.first"),
        |world, tick| {
            assert_eq!(tick.dt, 0.);
            assert_eq!(tick.tick, world.tick());
            world.resource_mut::<Progress>().unwrap().points += 1;
            Ok(())
        },
    )
    .unwrap();
    b.add_reconcile_system(
        SystemDescriptor::new("fixture.reconcile.check").after("fixture.reconcile.first"),
        |world, _| {
            if world.resource::<Progress>().unwrap().points > 9 {
                return Err("candidate rejected".into());
            }
            Ok(())
        },
    )
    .unwrap();
    let source = b.build(scene(1), 7).unwrap();
    let before = source.checkpoint().unwrap();
    let candidate = source
        .edited_candidate(|world| {
            world.resource_mut::<Progress>().unwrap().points = 7;
            Ok(())
        })
        .unwrap();
    assert_eq!(candidate.world().resource::<Progress>().unwrap().points, 8);
    assert_eq!(candidate.tick(), source.tick());
    assert_eq!(candidate.world().resource::<Visit>().unwrap().startups, 1);
    assert!(
        source
            .edited_candidate(|world| {
                world.resource_mut::<Progress>().unwrap().points = 9;
                Ok(())
            })
            .is_err()
    );
    assert_eq!(source.checkpoint().unwrap(), before);
}

#[test]
fn composed_construction_keeps_original_source_identity_and_explicit_clock() {
    let authored = scene(3);
    let mut b = builder(true);
    b.add_startup_system(SystemDescriptor::new("fixture.clock"), |world, context| {
        assert_eq!(context.tick, world.tick());
        Ok(())
    })
    .unwrap();
    let composed = b
        .clone()
        .build_composed(authored.clone(), 7, 42, BTreeMap::new(), BTreeMap::new())
        .unwrap();
    assert_eq!(composed.tick(), 42);
    let restored = b
        .clone()
        .restore_checkpoint(authored.clone(), composed.checkpoint().unwrap())
        .unwrap();
    assert_eq!(
        restored.checkpoint().unwrap(),
        composed.checkpoint().unwrap()
    );
    assert!(
        b.build_composed(
            authored,
            7,
            engine_core::MAX_TICK + 1,
            BTreeMap::new(),
            BTreeMap::new()
        )
        .is_err()
    );
}
