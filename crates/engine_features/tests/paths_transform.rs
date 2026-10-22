use engine_core::{Body, Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::Scene;
use serde_json::json;

const PATH: &str = "a5200000-0000-4000-8000-000000000001";
const FOLLOWER: &str = "a5200000-0000-4000-8000-000000000002";
const OTHER: &str = "a5200000-0000-4000-8000-000000000003";

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
}

fn scene() -> Scene {
    serde_json::from_value(json!({
        "schema_version":1,"id":"a5200000-0000-4000-8000-000000000000","label":"Path translation fixture",
        "entities":{
            PATH:{"label":"World path","components":{
                SPATIAL_PATH:{"points":[{"position":[0,0,0]},{"position":[4,0,0]}]}
            }},
            FOLLOWER:{"label":"Visual follower","components":{
                "engine.transform3d@1":{"translation":[-5,2,1],"rotation":[0,0,1,0],"scale":[2,3,4]},
                PATH_FOLLOWER:{"path":PATH,"speed":60,"start_distance":2,"mode":"clamp","autoplay":true},
                PATH_TRANSFORM:{}
            }},
            OTHER:{"label":"Other","components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}
            }}
        }
    })).unwrap()
}

fn transform(run: &Engine) -> &Transform {
    run.world().get::<Transform>(FOLLOWER).unwrap()
}

#[test]
fn explicit_adapter_applies_final_clamp_and_preserves_rotation_scale_and_restore() {
    let source = scene();
    let mut run = builder().build(source.clone(), 1).unwrap();
    assert_eq!(transform(&run).translation, [-5., 2., 1.]);
    run.step(InputState::default()).unwrap();
    assert_eq!(transform(&run).translation, [3., 0., 0.]);
    assert_eq!(transform(&run).rotation, [0., 0., 1., 0.]);
    assert_eq!(transform(&run).scale, [2., 3., 4.]);
    let mut restored = builder()
        .restore_checkpoint(source, run.checkpoint().unwrap())
        .unwrap();
    run.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(transform(&run).translation, [4., 0., 0.]);
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    run.step(InputState::default()).unwrap();
    assert_eq!(transform(&run).translation, [4., 0., 0.]);
}

#[test]
fn intent_only_follower_zero_delta_and_inactive_adapter_preserve_transform() {
    let mut source = scene();
    source
        .entities
        .get_mut(FOLLOWER)
        .unwrap()
        .components
        .remove(PATH_TRANSFORM);
    let mut intent = builder().build(source, 1).unwrap();
    intent.step(InputState::default()).unwrap();
    assert_eq!(transform(&intent).translation, [-5., 2., 1.]);

    let run = builder().build(scene(), 1).unwrap();
    let mut run = run
        .edited_candidate(|world| {
            world.get_mut::<Transform>(FOLLOWER).unwrap().translation = [9., 8., 7.];
            world.set_entity_active(FOLLOWER, false)
        })
        .unwrap();
    assert_eq!(transform(&run).translation, [9., 8., 7.]);
    run.step(InputState::default()).unwrap();
    assert_eq!(transform(&run).translation, [9., 8., 7.]);
    let mut run = run
        .edited_candidate(|world| world.set_entity_active(FOLLOWER, true))
        .unwrap();
    assert_eq!(transform(&run).translation, [9., 8., 7.]);
    run.step(InputState::default()).unwrap();
    assert_eq!(transform(&run).translation, [3., 0., 0.]);
}

#[test]
fn adapter_rejects_parented_physical_rig_and_legacy_translation_owners() {
    let mut parented = scene();
    parented.entities.get_mut(FOLLOWER).unwrap().parent = Some(OTHER.into());
    assert!(
        builder()
            .build(parented, 1)
            .err()
            .unwrap()
            .contains("path_transform_authority")
    );

    for component in ["engine.body@1", "engine.joint@1", "engine.rig@1"] {
        let mut source = scene();
        source
            .entities
            .get_mut(FOLLOWER)
            .unwrap()
            .components
            .insert(component.into(), json!({}));
        let diagnostics = builder().build(source, 1).err().unwrap();
        assert!(
            diagnostics.contains("path_transform_authority"),
            "{diagnostics}"
        );
    }
    let mut source = scene();
    source.entities.get_mut(OTHER).unwrap().parent = Some(FOLLOWER.into());
    source.entities.get_mut(OTHER).unwrap().components.insert(
        "engine.body@1".into(),
        json!({"kind":"dynamic","solid":true}),
    );
    assert!(
        builder()
            .build(source, 1)
            .err()
            .unwrap()
            .contains("path_transform_authority")
    );

    let mut source = scene();
    source.entities.get_mut(FOLLOWER).unwrap().components.insert(ANIMATION.into(), json!({
        "duration_ticks":4,"tracks":[{"property":"translation","keys":[{"tick":0,"value":[0,0,0]}]}]
    }));
    assert!(
        builder()
            .build(source, 1)
            .err()
            .unwrap()
            .contains("path_transform_authority")
    );
}

#[test]
fn adapter_rejects_sequence_translation_including_registered_aliases() {
    use engine_features::sequence_targets::*;
    let mut registry = SequenceTargetRegistry::builtin();
    registry
        .register(SequenceTargetAdapter::component::<Transform>(
            SequenceTargetDescriptor {
                property: "test.path_translation".into(),
                component: "engine.transform3d@1".into(),
                write_paths: vec!["/translation/0".into()],
                value_types: vec![SequenceValueType::Vec3],
                parameter: false,
                bounds: None,
                description: "Translation alias".into(),
            },
            |value, _| Ok(SequenceValue::Vec3(value.translation)),
            |_, _, _| Ok(()),
            |_| Ok(()),
            |_, _| Ok(()),
        ))
        .unwrap();
    for property in ["transform.translation", "test.path_translation"] {
        let mut builder = EngineBuilder::new();
        registry.clone().install(&mut builder).unwrap();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let mut source = scene();
        source.entities.get_mut(OTHER).unwrap().components.insert(
            SEQUENCE.into(),
            json!({
                "duration_ticks":4,"autoplay":false,"tracks":[{
                    "target":{"entity_id":FOLLOWER,"property":property},
                    "keys":[{"tick":0,"value":{"type":"vec3","value":[0,0,0]}}]
                }]
            }),
        );
        assert!(
            builder
                .build(source, 1)
                .err()
                .unwrap()
                .contains("path_transform_authority")
        );
    }
}

#[test]
fn source_edit_between_sampling_and_adapter_preserves_last_transform() {
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("fixture.edit_path_after_sampling")
                .after("features.paths")
                .before("features.path_transform")
                .writes(SPATIAL_PATH),
            |world, _| {
                world.get_mut::<SpatialPath>(PATH).unwrap().points[1].position = [8., 0., 0.];
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(scene(), 1).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(transform(&run).translation, [-5., 2., 1.]);
    run.step(InputState::default()).unwrap();
    assert_eq!(
        run.world()
            .get::<PathFollowerState>(FOLLOWER)
            .unwrap()
            .status,
        PathStatus::SourceChanged
    );
    assert_eq!(transform(&run).translation, [-5., 2., 1.]);
}

#[test]
fn authority_added_between_sampling_and_adapter_errors_before_translation_write() {
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("fixture.add_physical_authority_after_sampling")
                .after("features.paths")
                .before("features.path_transform")
                .writes("engine.body@1"),
            |world, _| {
                world.insert(
                    FOLLOWER,
                    Body {
                        kind: "dynamic".into(),
                        solid: true,
                    },
                )
            },
        )
        .unwrap();
    let mut run = builder.build(scene(), 1).unwrap();
    assert!(run.step(InputState::default()).is_err());
    assert!(run.world().get::<Body>(FOLLOWER).is_some());
    assert_eq!(transform(&run).translation, [-5., 2., 1.]);
}

#[test]
fn large_legal_intent_path_requires_adapter_control_hull_admission() {
    let mut source = scene();
    source.entities.get_mut(PATH).unwrap().components.insert(
        SPATIAL_PATH.into(),
        json!({"points":[
            {"position":[90000,0,0],"outgoing":[100000,0,0]},
            {"position":[100000,0,0],"incoming":[100000,0,0]}
        ]}),
    );
    let path: SpatialPath =
        serde_json::from_value(source.entities[PATH].components[SPATIAL_PATH].clone()).unwrap();
    let baked = path.bake().unwrap();
    let distance = baked.length() / 2.;
    assert!(
        baked
            .sample(distance, PathSampling::Clamp)
            .unwrap()
            .position[0]
            > 100000.
    );
    let error = builder().build(source.clone(), 1).err().unwrap();
    assert!(error.contains("path_transform_authority") && error.contains("control hull"));

    source
        .entities
        .get_mut(FOLLOWER)
        .unwrap()
        .components
        .remove(PATH_TRANSFORM);
    let run = builder().build(source, 1).unwrap();
    let run = run
        .edited_candidate(|world| seek_path_follower(world, FOLLOWER, distance))
        .unwrap();
    assert!(
        run.world()
            .get::<PathFollowerState>(FOLLOWER)
            .unwrap()
            .sample
            .position[0]
            > 100000.
    );
    assert_eq!(transform(&run).translation, [-5., 2., 1.]);
}

#[test]
fn out_of_bounds_historical_sample_rejects_candidate_atomically() {
    let run = builder().build(scene(), 1).unwrap();
    let original = run.checkpoint().unwrap();
    let error = run
        .edited_candidate(|world| {
            world
                .get_mut::<PathFollowerState>(FOLLOWER)
                .unwrap()
                .sample
                .position[0] = 100001.;
            world.get_mut::<Transform>(OTHER).unwrap().translation = [1., 2., 3.];
            Ok(())
        })
        .err()
        .unwrap();
    assert!(error.contains("path_transform_authority") && error.contains("retained sample"));
    assert_eq!(run.checkpoint().unwrap(), original);
}

#[test]
fn missing_path_retains_valid_adapter_history_without_translation_writes() {
    let mut run = builder().build(scene(), 1).unwrap();
    run.step(InputState::default()).unwrap();
    let retained = transform(&run).clone();
    let mut run = run
        .edited_candidate(|world| {
            world.despawn(PATH)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(transform(&run), &retained);
    run.step(InputState::default()).unwrap();
    assert_eq!(transform(&run), &retained);
    assert_eq!(
        run.world()
            .get::<PathFollowerState>(FOLLOWER)
            .unwrap()
            .status,
        PathStatus::SourceExpired
    );
}
