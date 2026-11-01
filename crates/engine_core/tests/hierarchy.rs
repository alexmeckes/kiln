use engine_core::{
    Engine, EngineBuilder, EngineWorld, EntityBatch, Transform,
    activation::{Activation, ActivationPlugin},
};
use engine_model::{EntityDef, Scene};
use glam::{Mat4, Quat, Vec3};
use serde_json::json;
use std::collections::BTreeMap;

const ROOT: &str = "cd000000-0000-4000-8000-000000000001";
const BRIDGE: &str = "cd000000-0000-4000-8000-000000000002";
const CHILD: &str = "cd000000-0000-4000-8000-000000000003";
const OTHER: &str = "cd000000-0000-4000-8000-000000000004";

fn entity(parent: Option<&str>, transformed: bool) -> EntityDef {
    EntityDef {
        label: "Hierarchy probe".into(),
        parent: parent.map(str::to_owned),
        components: if transformed {
            BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))])
        } else {
            BTreeMap::new()
        },
    }
}
fn engine() -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(ActivationPlugin).unwrap();
    let mut scene = engine_legacy::sample_scene();
    scene.entities = BTreeMap::from([
        (ROOT.into(), entity(None, true)),
        (BRIDGE.into(), entity(Some(ROOT), false)),
        (CHILD.into(), entity(Some(BRIDGE), true)),
        (OTHER.into(), entity(None, true)),
    ]);
    builder.build(scene, 1).unwrap()
}
// The pre-cache algorithm is deliberately independent of the derived index.
fn legacy_matrix(world: &EngineWorld, id: &str) -> Mat4 {
    let mut chain = Vec::new();
    let mut current = Some(id);
    while let Some(node) = current {
        chain.push(world.get::<Transform>(node));
        current = world.parent(node);
    }
    let mut matrix = Mat4::IDENTITY;
    for t in chain.into_iter().rev().flatten() {
        matrix *= Mat4::from_scale_rotation_translation(
            Vec3::from_array(t.scale),
            Quat::from_array(t.rotation),
            Vec3::from_array(t.translation),
        );
    }
    matrix
}
fn check(world: &EngineWorld) {
    for id in world.ids() {
        assert_eq!(
            world
                .world_matrix(&id)
                .unwrap()
                .to_cols_array()
                .map(f32::to_bits),
            legacy_matrix(world, &id).to_cols_array().map(f32::to_bits),
            "{id}"
        );
    }
}

#[test]
fn stable_reads_and_sparse_writes_recompute_only_the_affected_subtree() {
    engine()
        .edited_candidate(|w| {
            check(w);
            for id in w.ids() {
                assert!(w.is_entity_active(&id));
            }
            let warm = w.hierarchy_stats();
            check(w);
            for id in w.ids() {
                assert!(w.is_entity_active(&id));
            }
            assert_eq!(warm, w.hierarchy_stats());
            w.get_mut::<Transform>(CHILD).unwrap().translation[0] = 2.;
            check(w);
            assert_eq!(
                w.hierarchy_stats().matrices_recomputed - warm.matrices_recomputed,
                1
            );
            let before = w.hierarchy_stats();
            w.get_mut::<Transform>(ROOT).unwrap().rotation = Quat::from_rotation_z(0.7).to_array();
            check(w);
            assert_eq!(
                w.hierarchy_stats().matrices_recomputed - before.matrices_recomputed,
                3
            );
            assert_eq!(
                w.hierarchy_stats().activations_recomputed,
                before.activations_recomputed
            );
            assert_eq!(w.hierarchy_stats().index_rebuilds, before.index_rebuilds);
            Ok(())
        })
        .unwrap();
}

#[test]
fn all_typed_activation_and_transform_paths_work_without_change_tracking() {
    engine()
        .edited_candidate(|w| {
            assert!(w.is_entity_active(CHILD));
            w.insert(ROOT, Activation { enabled: false })?;
            assert!(!w.is_entity_active(CHILD));
            assert!(w.is_entity_active(OTHER));
            let before = w.hierarchy_stats();
            w.get_mut::<Activation>(ROOT).unwrap().enabled = true;
            assert!(w.is_entity_active(CHILD));
            assert_eq!(
                w.hierarchy_stats().activations_recomputed - before.activations_recomputed,
                3
            );
            w.insert(BRIDGE, Activation { enabled: false })?;
            assert!(!w.is_entity_active(CHILD));
            w.remove_component::<Activation>(BRIDGE)?;
            assert!(w.is_entity_active(CHILD));
            w.insert(
                BRIDGE,
                Transform {
                    translation: [3., 2., 1.],
                    ..Default::default()
                },
            )?;
            check(w);
            w.remove_component::<Transform>(BRIDGE)?;
            check(w);
            let before = w.hierarchy_stats();
            assert!(w.get_mut::<Transform>(BRIDGE).is_none());
            assert!(!w.remove_component::<Transform>(BRIDGE)?);
            check(w);
            assert_eq!(before, w.hierarchy_stats());
            Ok(())
        })
        .unwrap();
}

#[test]
fn committed_structure_updates_index_and_failed_edits_preserve_warm_cache() {
    engine()
        .edited_candidate(|w| {
            check(w);
            assert_eq!(w.children(ROOT), vec![BRIDGE]);
            assert_eq!(w.children(BRIDGE), vec![CHILD]);
            let before = w.hierarchy_stats();
            assert!(w.set_parent(ROOT, Some(CHILD)).is_err());
            check(w);
            assert_eq!(before, w.hierarchy_stats());
            w.set_entity_active(OTHER, false)?;
            w.set_parent(BRIDGE, Some(OTHER))?;
            assert!(w.children(ROOT).is_empty());
            assert_eq!(w.children(OTHER), vec![BRIDGE]);
            assert!(!w.is_entity_active(CHILD));
            check(w);
            let mut replacement = w.scene()?.entities[BRIDGE].clone();
            replacement.parent = Some(ROOT.into());
            replacement
                .components
                .insert("engine.activation@1".into(), json!({"enabled": false}));
            w.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(BRIDGE.into(), replacement)]),
                ..Default::default()
            })?;
            assert_eq!(w.children(ROOT), vec![BRIDGE]);
            assert!(w.children(OTHER).is_empty());
            assert!(!w.is_entity_active(CHILD));
            check(w);
            assert_eq!(w.despawn(BRIDGE)?, vec![BRIDGE, CHILD]);
            assert!(w.children(ROOT).is_empty());
            w.spawn_batch(BTreeMap::from([
                (BRIDGE.into(), entity(Some(OTHER), true)),
                (CHILD.into(), entity(Some(BRIDGE), true)),
            ]))?;
            assert_eq!(w.children(OTHER), vec![BRIDGE]);
            assert!(!w.is_entity_active(CHILD));
            check(w);
            Ok(())
        })
        .unwrap();
}

#[test]
fn nonfinite_cached_ancestors_report_the_requested_entity_and_recover() {
    engine()
        .edited_candidate(|w| {
            w.get_mut::<Transform>(ROOT).unwrap().translation[0] = f32::INFINITY;
            assert_eq!(
                w.world_matrix(ROOT).unwrap_err(),
                format!("Entity {ROOT} has a non-finite world matrix")
            );
            assert_eq!(
                w.world_matrix(CHILD).unwrap_err(),
                format!("Entity {CHILD} has a non-finite world matrix")
            );
            w.get_mut::<Transform>(ROOT).unwrap().translation[0] = 4.;
            check(w);
            Ok(())
        })
        .unwrap();
}

#[test]
fn deep_reverse_uuid_chains_preserve_exact_arithmetic_and_restore() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(ActivationPlugin).unwrap();
    let ids: Vec<_> = (0..128)
        .rev()
        .map(|n| format!("ce000000-0000-4000-8000-{n:012x}"))
        .collect();
    let mut scene: Scene = engine_legacy::sample_scene();
    scene.entities.clear();
    for (i, id) in ids.iter().enumerate() {
        let mut e = entity(i.checked_sub(1).map(|n| ids[n].as_str()), i % 3 != 0);
        if i % 3 != 0 {
            e.components.insert(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [i as f32 * 0.017, -0.21, 0.11],
                    rotation: Quat::from_rotation_z(i as f32 * 0.001).to_array(),
                    scale: [1.001, 0.999, 1.],
                }),
            );
        }
        scene.entities.insert(id.clone(), e);
    }
    let engine = builder.build(scene, 1).unwrap();
    check(engine.world());
    let saved = engine.checkpoint().unwrap();
    let restored = engine.restored_candidate(saved.clone()).unwrap();
    check(restored.world());
    assert_eq!(saved, restored.checkpoint().unwrap());
    let warm = restored.world().hierarchy_stats();
    check(restored.world());
    assert_eq!(warm, restored.world().hierarchy_stats());
}

#[test]
fn hierarchy_cache_preserves_world_send_sync_traits() {
    fn assert_traits<T: Send + Sync>() {}
    assert_traits::<EngineWorld>();
}
