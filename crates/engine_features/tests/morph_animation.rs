use engine_core::{
    Checkpoint, ENTITY_LIFECYCLE, EngineBuilder, InputState, MorphWeights, SystemDescriptor,
    Transform,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
const MESH: &str = "7d000000-0000-4000-8000-000000000001";
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "7d000000-0000-4000-8000-000000000000".into(),
        label: "Morph contract".into(),
        entities: BTreeMap::from([(
            MESH.into(),
            EntityDef {
                label: "Mesh".into(),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        "engine.mesh@1".into(),
                        json!({"asset":"a".repeat(64),"node_index":0}),
                    ),
                    (
                        engine_core::MORPH_WEIGHTS.into(),
                        json!({"weights":[0.,0.]}),
                    ),
                    (
                        MORPH_ANIMATION.into(),
                        json!({"rest_weights":[0.,0.],"autoplay":"smile","clips":{
                            "smile":{"duration_ticks":10,"looped":true,"keys":[{"tick":0,"value":[0.,0.]},{"tick":10,"value":[1.,-0.5]}]},
                            "blink":{"duration_ticks":8,"looped":false,"keys":[{"tick":0,"value":[0.,1.]},{"tick":8,"value":[0.,0.]}]}
                        }}),
                    ),
                ]),
            },
        )]),
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    for a in ["pause", "resume", "blink", "seek", "bad"] {
        b.register_action(a, "Morph test action", 0., 1.).unwrap();
    }
    b.add_system(
        SystemDescriptor::new("morph.controls").before("features.morph_animation"),
        |world, c| {
            if c.input.action("pause") > 0. {
                pause_morph_animation(world, MESH)?;
            }
            if c.input.action("resume") > 0. {
                resume_morph_animation(world, MESH)?;
            }
            if c.input.action("blink") > 0. {
                play_morph_animation(world, MESH, "blink", 4, false)?;
            }
            if c.input.action("seek") > 0. {
                seek_morph_animation(world, MESH, 5)?;
            }
            if c.input.action("bad") > 0. {
                let before = world.get::<MorphAnimationState>(MESH).unwrap().clone();
                assert!(play_morph_animation(world, MESH, "missing", 4, false).is_err());
                assert_eq!(world.get::<MorphAnimationState>(MESH).unwrap(), &before);
            }
            Ok(())
        },
    )
    .unwrap();
    b
}
fn input(name: &str) -> InputState {
    InputState {
        actions: BTreeMap::from([(name.into(), 1.)]),
        messages: Vec::new(),
    }
}
#[test]
fn morph_sampling_loop_pause_seek_crossfade_and_one_shot_are_explicit() {
    let mut e = builder().build(scene(), 8).unwrap();
    e.advance(5, InputState::default()).unwrap();
    assert_eq!(
        e.world().get::<MorphWeights>(MESH).unwrap().weights,
        vec![0.5, -0.25]
    );
    e.step(input("pause")).unwrap();
    e.advance(4, InputState::default()).unwrap();
    assert_eq!(
        e.world().get::<MorphWeights>(MESH).unwrap().weights,
        vec![0.5, -0.25]
    );
    e.step(input("blink")).unwrap();
    let weights = &e.world().get::<MorphWeights>(MESH).unwrap().weights;
    assert_eq!(weights, &vec![0.375, 0.03125]);
    e.advance(7, InputState::default()).unwrap();
    assert_eq!(
        e.world().get::<MorphWeights>(MESH).unwrap().weights,
        vec![0., 0.]
    );
    assert!(!e.world().get::<MorphAnimationState>(MESH).unwrap().playing);
    e.step(input("seek")).unwrap();
    assert_eq!(
        e.world().get::<MorphWeights>(MESH).unwrap().weights,
        vec![0., 0.375]
    );
    e.step(input("bad")).unwrap();
    e.checkpoint().unwrap();
}
#[test]
fn a_saved_active_morph_fade_restores_every_tick_exactly() {
    let mut e = builder().build(scene(), 8).unwrap();
    e.advance(3, InputState::default()).unwrap();
    e.step(input("blink")).unwrap();
    let cp = e.checkpoint().unwrap();
    let mut other = builder()
        .restore_checkpoint(
            scene(),
            serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap(),
        )
        .unwrap();
    for _ in 0..20 {
        e.step(InputState::default()).unwrap();
        other.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), other.checkpoint().unwrap());
    }
}
#[test]
fn mismatched_morph_output_and_source_dimensions_are_rejected() {
    let mut bad = scene();
    bad.entities
        .get_mut(MESH)
        .unwrap()
        .components
        .get_mut(MORPH_ANIMATION)
        .unwrap()["clips"]["smile"]["keys"][0]["value"] = json!([0.]);
    assert!(builder().build(bad, 1).is_err());
    let mut e = builder().build(scene(), 8).unwrap();
    e.advance(3, InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    let mut cp = before.clone();
    cp.scene
        .entities
        .get_mut(MESH)
        .unwrap()
        .components
        .get_mut(engine_core::MORPH_WEIGHTS)
        .unwrap()["weights"] = json!([0.8, 0.8]);
    cp.checksum = engine_core::canonical_hash(&(
        cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
    assert!(e.restore(cp).is_err());
    assert_eq!(e.checkpoint().unwrap(), before);
}

#[test]
fn reconcile_keeps_active_morph_fade_and_initializes_only_new_meshes() {
    let mut engine = builder().build(scene(), 29).unwrap();
    engine.advance(3, InputState::default()).unwrap();
    engine.step(input("blink")).unwrap();
    let before = engine.checkpoint().unwrap();
    let newcomer = "7d000000-0000-4000-8000-000000000002";
    let admitted = engine
        .edited_candidate(|world| world.spawn(newcomer, scene().entities.remove(MESH).unwrap()))
        .unwrap();
    assert_eq!(
        admitted.world().get::<MorphAnimationState>(MESH),
        engine.world().get::<MorphAnimationState>(MESH)
    );
    assert_eq!(
        admitted.world().get::<MorphWeights>(MESH),
        engine.world().get::<MorphWeights>(MESH)
    );
    assert_eq!(
        admitted
            .world()
            .get::<MorphAnimationState>(newcomer)
            .unwrap()
            .position_ticks,
        0
    );
    assert_eq!(
        admitted
            .world()
            .get::<MorphAnimationState>(newcomer)
            .unwrap()
            .sampled_tick,
        before.tick
    );
    let generation = before.resources[ENTITY_LIFECYCLE]["serial"]
        .as_u64()
        .unwrap()
        + 1;
    assert_eq!(
        admitted.world().entity_generation(newcomer),
        Some(generation)
    );
    let removed = admitted
        .edited_candidate(|world| {
            world.despawn(newcomer)?;
            Ok(())
        })
        .unwrap();
    // Destruction never rewinds the lifecycle serial (docs/entity-lifecycle.md); the
    // round trip leaves only that consumed generation behind.
    let removed = removed.checkpoint().unwrap();
    let mut lifecycle = before.resources[ENTITY_LIFECYCLE].clone();
    lifecycle["serial"] = json!(generation);
    assert_eq!(removed.resources[ENTITY_LIFECYCLE], lifecycle);
    assert_eq!(without_lifecycle(&removed), without_lifecycle(&before));
    assert_eq!(engine.checkpoint().unwrap(), before);
}

/// Everything except the lifecycle resource and the checksum that covers it.
fn without_lifecycle(checkpoint: &Checkpoint) -> Checkpoint {
    let mut checkpoint = checkpoint.clone();
    checkpoint.resources.remove(ENTITY_LIFECYCLE);
    checkpoint.checksum.clear();
    checkpoint
}
