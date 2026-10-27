#[allow(dead_code)]
#[path = "../examples/support/ik_demo.rs"]
mod fixture;
use engine_core::{
    Checkpoint, ENTITY_LIFECYCLE, EngineBuilder, InputState, SystemDescriptor, Transform,
};
use engine_features::*;
use engine_model::EntityDef;
use glam::{Quat, Vec3};
use serde_json::json;
use std::collections::BTreeMap;
const CONSTRAINT: &str = "79000000-0000-4000-8000-000000000011";

/// The lifecycle serial counts committed spawn batches; destruction never rewinds it
/// (docs/entity-lifecycle.md).
fn lifecycle_serial(checkpoint: &Checkpoint) -> u64 {
    checkpoint.resources[ENTITY_LIFECYCLE]["serial"]
        .as_u64()
        .unwrap()
}
/// Everything except the lifecycle resource and the checksum that covers it.
fn without_lifecycle(checkpoint: &Checkpoint) -> Checkpoint {
    let mut checkpoint = checkpoint.clone();
    checkpoint.resources.remove(ENTITY_LIFECYCLE);
    checkpoint.checksum.clear();
    checkpoint
}
fn scene(graph: bool) -> engine_model::Scene {
    let mut scene = fixture::scene(graph);
    scene
        .entities
        .get_mut(fixture::IK)
        .unwrap()
        .components
        .insert(
            FOOT_PLANT.into(),
            json!(FootPlant {
                tracking: false,
                contact: Some([3., 2., 0.]),
                generation: 0,
                blend_ticks: 0
            }),
        );
    scene.entities.insert(
        CONSTRAINT.into(),
        EntityDef {
            label: "Foot orientation".into(),
            parent: None,
            components: BTreeMap::from([(
                JOINT_CONSTRAINT.into(),
                json!(JointConstraint {
                    rig: fixture::RIG_ID.into(),
                    joint: fixture::TIP.into(),
                    order: 0,
                    kind: JointConstraintKind::CopyRotation {
                        target: fixture::TARGET.into()
                    },
                    weight: 1.,
                    enabled: true
                }),
            )]),
        },
    );
    scene
}
fn builder() -> EngineBuilder {
    let mut b = fixture::builder().unwrap();
    for action in ["release_foot", "replant_foot", "move_contact"] {
        b.register_action(action, "Modifier test control", 0., 1.)
            .unwrap();
    }
    b.add_system(
        SystemDescriptor::new("modifier.controls").before("ik.controls"),
        |world, context| {
            if context.input.action("release_foot") > 0. {
                world.get_mut::<FootPlant>(fixture::IK).unwrap().contact = None;
            }
            if context.input.action("replant_foot") > 0. {
                let plant = world.get_mut::<FootPlant>(fixture::IK).unwrap();
                plant.contact = Some([3.4, 2., 0.]);
                plant.generation += 1;
            }
            if context.input.action("move_contact") > 0. {
                world.get_mut::<FootPlant>(fixture::IK).unwrap().contact = Some([3.5, 2., 0.]);
            }
            Ok(())
        },
    )
    .unwrap();
    b
}
#[test]
fn plant_stays_in_world_space_as_owner_moves_and_contact_samples_shift() {
    for graph in [false, true] {
        let mut e = builder().build(scene(graph), 23).unwrap();
        e.step(fixture::input(&[
            ("move_owner", 0.25),
            ("move_contact", 1.),
        ]))
        .unwrap();
        let state = e.world().get::<FootPlantState>(fixture::IK).unwrap();
        assert_eq!(state.anchor_world, Some([3., 2., 0.]));
        let tip = e
            .world()
            .world_matrix(fixture::TIP)
            .unwrap()
            .transform_point3(Vec3::ZERO);
        assert!((tip - Vec3::new(3., 2., 0.)).length() < 1e-5, "{tip:?}");
        e.step(fixture::input(&[("replant_foot", 1.)])).unwrap();
        assert_eq!(
            e.world()
                .get::<FootPlantState>(fixture::IK)
                .unwrap()
                .anchor_world,
            Some([3.4, 2., 0.])
        );
        e.step(fixture::input(&[("release_foot", 1.)])).unwrap();
        assert_eq!(
            e.world()
                .get::<FootPlantState>(fixture::IK)
                .unwrap()
                .blend_weight,
            0.
        );
        assert_eq!(
            e.world()
                .get::<TwoBoneIkState>(fixture::IK)
                .unwrap()
                .sampled
                .weight,
            0.
        );
    }
}
#[test]
fn paused_pending_contacts_restore_and_replay_exactly() {
    for graph in [false, true] {
        let mut e = builder().build(scene(graph), 23).unwrap();
        e.advance(7, InputState::default()).unwrap();
        e.step(fixture::input(&[("pause", 1.)])).unwrap();
        let old = e
            .world()
            .get::<FootPlantState>(fixture::IK)
            .unwrap()
            .clone();
        e.step(fixture::input(&[("release_foot", 1.), ("move_owner", 0.3)]))
            .unwrap();
        assert_eq!(e.world().get::<FootPlantState>(fixture::IK).unwrap(), &old);
        let checkpoint = e.checkpoint().unwrap();
        let mut restored = builder()
            .restore_checkpoint(scene(graph), checkpoint)
            .unwrap();
        for input in [
            fixture::input(&[("sample", 1.)]),
            fixture::input(&[("resume", 1.)]),
            fixture::input(&[("replant_foot", 1.)]),
            InputState::default(),
        ] {
            e.step(input.clone()).unwrap();
            restored.step(input).unwrap();
            assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
    }
}
#[test]
fn foot_fades_are_integer_state_and_release_without_accumulating_pose() {
    let mut s = scene(false);
    s.entities
        .get_mut(fixture::IK)
        .unwrap()
        .components
        .get_mut(FOOT_PLANT)
        .unwrap()["blend_ticks"] = json!(4);
    let mut e = builder().build(s, 9).unwrap();
    e.advance(4, InputState::default()).unwrap();
    assert_eq!(
        e.world()
            .get::<FootPlantState>(fixture::IK)
            .unwrap()
            .blend_weight,
        1.
    );
    e.step(fixture::input(&[("release_foot", 1.)])).unwrap();
    assert_eq!(
        e.world()
            .get::<FootPlantState>(fixture::IK)
            .unwrap()
            .blend_weight,
        0.75
    );
    e.advance(3, InputState::default()).unwrap();
    assert_eq!(
        e.world()
            .get::<FootPlantState>(fixture::IK)
            .unwrap()
            .anchor_world,
        None
    );
    e.checkpoint().unwrap();
}
#[test]
fn constraints_copy_and_aim_without_disturbing_foot_endpoint() {
    for kind in [
        JointConstraintKind::CopyRotation {
            target: fixture::TARGET.into(),
        },
        JointConstraintKind::Aim {
            target: fixture::POLE.into(),
            axis: [1., 0., 0.],
        },
    ] {
        let mut s = scene(false);
        s.entities
            .get_mut(CONSTRAINT)
            .unwrap()
            .components
            .get_mut(JOINT_CONSTRAINT)
            .unwrap()["kind"] = json!(kind);
        let e = builder().build(s, 1).unwrap();
        let tip = e.world().world_matrix(fixture::TIP).unwrap();
        assert!((tip.transform_point3(Vec3::ZERO) - Vec3::new(3., 2., 0.)).length() < 1e-5);
        let axis = tip.transform_vector3(Vec3::X).normalize();
        match kind {
            JointConstraintKind::CopyRotation { .. } => assert!((axis - Vec3::X).length() < 1e-5),
            _ => assert!((axis - Vec3::NEG_X).length() < 1e-5),
        }
        e.checkpoint().unwrap();
    }
}
#[test]
fn rest_relative_rotation_limits_and_constraint_order_are_observable() {
    let mut s = scene(false);
    s.entities.remove(fixture::IK);
    s.entities
        .get_mut(fixture::TARGET)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["rotation"] = json!(Quat::from_rotation_z(0.8).to_array());
    let limit_id = "79000000-0000-4000-8000-000000000012";
    let mut limit = s.entities[CONSTRAINT].clone();
    limit.components.get_mut(JOINT_CONSTRAINT).unwrap()["kind"] =
        json!(JointConstraintKind::RotationLimit {
            minimum: [-0.1; 3],
            maximum: [0.1; 3]
        });
    limit.components.get_mut(JOINT_CONSTRAINT).unwrap()["order"] = json!(1);
    s.entities.insert(limit_id.into(), limit);
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    let e = b.build(s, 8).unwrap();
    let q = Quat::from_array(e.world().get::<Transform>(fixture::TIP).unwrap().rotation);
    assert!((q.to_euler(glam::EulerRot::XYZ).2 - 0.1).abs() < 1e-6);
    assert!(
        e.world()
            .get::<JointConstraintState>(limit_id)
            .unwrap()
            .constrained
    );
    e.checkpoint().unwrap();
}
#[test]
fn constraints_reject_ik_authority_conflicts_and_animated_target_feedback() {
    for field in ["joint", "target"] {
        let mut s = scene(false);
        let value = s
            .entities
            .get_mut(CONSTRAINT)
            .unwrap()
            .components
            .get_mut(JOINT_CONSTRAINT)
            .unwrap();
        if field == "joint" {
            value[field] = json!(fixture::UPPER);
        } else {
            value["kind"][field] = json!(fixture::MIDDLE);
        }
        assert!(builder().build(s, 1).is_err());
    }
}
#[test]
fn resigned_foot_and_constraint_observation_tampering_is_rejected_atomically() {
    let mut e = builder().build(scene(false), 13).unwrap();
    e.advance(3, InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    for (id, component, field, value) in [
        (
            fixture::IK,
            FOOT_PLANT_STATE,
            "target_in_rig",
            json!([1., 1., 1.]),
        ),
        (fixture::IK, FOOT_PLANT_STATE, "blend_weight", json!(0.5)),
        (
            CONSTRAINT,
            JOINT_CONSTRAINT_STATE,
            "output_rotation",
            json!([0., 0., 1., 0.]),
        ),
    ] {
        let mut checkpoint = before.clone();
        checkpoint
            .scene
            .entities
            .get_mut(id)
            .unwrap()
            .components
            .get_mut(component)
            .unwrap()[field] = value;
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
        assert!(e.restore(checkpoint).is_err());
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}

#[test]
fn constraint_observations_require_a_reconstructable_base_pose() {
    let mut source = scene(false);
    source.entities.remove(fixture::IK);
    let mut engine = builder().build(source, 7).unwrap();
    let before = engine.checkpoint().unwrap();
    let mut checkpoint = before.clone();
    checkpoint
        .scene
        .entities
        .get_mut(fixture::RIG_ID)
        .unwrap()
        .components
        .remove(RIG_STATE);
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
    assert!(engine.restore(checkpoint).is_err());
    assert_eq!(engine.checkpoint().unwrap(), before);
}

#[test]
fn closed_fragment_reconcile_initializes_new_clocks_and_preserves_retained_state_exactly() {
    for graph in [false, true] {
        let mut engine = builder().build(scene(graph), 31).unwrap();
        engine.advance(11, InputState::default()).unwrap();
        engine.step(fixture::input(&[("pause", 1.)])).unwrap();
        let before = engine.checkpoint().unwrap();
        let mut fragment = scene(graph).entities;
        let mapping: BTreeMap<String, String> = fragment
            .keys()
            .map(|id| (id.clone(), id.replacen("79", "78", 1)))
            .collect();
        let registry = builder();
        for entity in fragment.values_mut() {
            entity.parent = entity.parent.as_ref().map(|id| mapping[id].clone());
            engine_features::remap_entity_references(entity, &mapping, registry.model_registry())
                .unwrap();
        }
        let fragment: BTreeMap<_, _> = fragment
            .into_iter()
            .map(|(id, e)| (mapping[&id].clone(), e))
            .collect();
        let inserted: Vec<_> = fragment.keys().cloned().collect();
        // The batch is one committed spawn: its members share the next generation.
        let generation = lifecycle_serial(&before) + 1;
        let admitted = engine
            .edited_candidate(|world| world.spawn_batch(fragment))
            .unwrap();
        assert_eq!(engine.checkpoint().unwrap(), before);
        let after = admitted.checkpoint().unwrap();
        assert_eq!(after.tick, before.tick);
        assert_eq!(after.events, before.events);
        assert_eq!(lifecycle_serial(&after), generation);
        for id in &inserted {
            assert_eq!(admitted.world().entity_generation(id), Some(generation));
        }
        for id in before.scene.entities.keys() {
            assert_eq!(
                admitted.world().entity_generation(id),
                engine.world().entity_generation(id)
            );
        }
        assert_eq!(
            without_lifecycle(&after).resources,
            without_lifecycle(&before).resources
        );
        for (id, entity) in &before.scene.entities {
            assert_eq!(&after.scene.entities[id], entity);
        }
        let new_rig = &mapping[fixture::RIG_ID];
        if graph {
            assert_eq!(
                admitted
                    .world()
                    .get::<AnimationBlendState>(new_rig)
                    .unwrap()
                    .clips["sway"]
                    .position_ticks,
                0
            );
        } else {
            assert_eq!(
                admitted
                    .world()
                    .get::<RigState>(new_rig)
                    .unwrap()
                    .position_ticks,
                0
            );
        }
        assert_eq!(
            admitted
                .world()
                .get::<FootPlantState>(&mapping[fixture::IK])
                .unwrap()
                .sampled_tick,
            before.tick
        );
        let removed = admitted
            .edited_candidate(|world| {
                for id in inserted {
                    if world.contains(&id) {
                        world.despawn(&id)?;
                    }
                }
                Ok(())
            })
            .unwrap();
        // Despawn drops the newcomers' generations but keeps the consumed serial.
        let removed = removed.checkpoint().unwrap();
        let mut lifecycle = before.resources[ENTITY_LIFECYCLE].clone();
        lifecycle["serial"] = json!(generation);
        assert_eq!(removed.resources[ENTITY_LIFECYCLE], lifecycle);
        assert_eq!(without_lifecycle(&removed), without_lifecycle(&before));
    }
}
