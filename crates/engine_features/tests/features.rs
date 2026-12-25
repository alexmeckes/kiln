#[path = "../examples/support/demo.rs"]
mod demo;
use engine_core::{EngineBuilder, InputState, Material, Transform};
use engine_features::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
fn engine(looped: bool) -> engine_core::Engine {
    let builder = demo::builder().unwrap();
    let scene = demo::scene(&builder, looped).unwrap();
    builder.build(scene, 7).unwrap()
}
#[test]
fn animation_endpoints_rotation_material_markers_and_audio_end_are_exact() {
    let mut run = engine(false);
    run.advance(3, InputState::default()).unwrap();
    let transform = run.world().get::<Transform>(demo::ENTITY).unwrap();
    assert_eq!(transform.translation, [3., 0., 0.]);
    assert_eq!(transform.scale, [1.5; 3]);
    assert!((transform.rotation.iter().map(|v| v * v).sum::<f32>() - 1.).abs() < 0.00001);
    let material = run.world().get::<Material>(demo::ENTITY).unwrap();
    assert_eq!(material.color, [0.5; 3]);
    assert_eq!(material.roughness, 0.5);
    assert_eq!(material.metallic, 0.5);
    assert_eq!(
        run.world()
            .events()
            .iter()
            .filter(|e| e.kind == "animation.marker" && e.message == "middle")
            .count(),
        1
    );
    run.advance(3, InputState::default()).unwrap();
    assert_eq!(
        run.world()
            .get::<Transform>(demo::ENTITY)
            .unwrap()
            .translation,
        [6., 0., 0.]
    );
    assert!(
        !run.world()
            .get::<AnimationState>(demo::ENTITY)
            .unwrap()
            .playing
    );
    assert!(!run.world().get::<AudioState>(demo::ENTITY).unwrap().playing);
    let events = run.world().events().len();
    run.advance(4, InputState::default()).unwrap();
    assert_eq!(events, run.world().events().len());
}
#[test]
fn loop_pause_seek_resume_and_checkpoint_continue_all_registered_state() {
    let mut run = engine(true);
    run.advance(6, InputState::default()).unwrap();
    let state = run.world().get::<AnimationState>(demo::ENTITY).unwrap();
    assert_eq!(state.position_ticks, 0);
    assert_eq!(state.cycles, 1);
    run.step(demo::input("pause")).unwrap();
    run.advance(4, InputState::default()).unwrap();
    assert_eq!(
        run.world()
            .get::<AnimationState>(demo::ENTITY)
            .unwrap()
            .position_ticks,
        0
    );
    run.step(demo::input("seek")).unwrap();
    assert_eq!(
        run.world()
            .get::<Transform>(demo::ENTITY)
            .unwrap()
            .translation,
        [4., 0., 0.]
    );
    assert_eq!(
        run.world()
            .get::<AudioState>(demo::ENTITY)
            .unwrap()
            .position_ticks,
        4
    );
    run.step(demo::input("play")).unwrap();
    assert_eq!(
        run.world()
            .get::<AnimationState>(demo::ENTITY)
            .unwrap()
            .position_ticks,
        5
    );
    let checkpoint = run.checkpoint().unwrap();
    run.advance(7, InputState::default()).unwrap();
    let expected = run.snapshot().unwrap();
    run.restore(checkpoint).unwrap();
    run.advance(7, InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
}
#[test]
fn ui_binding_layout_and_registered_button_actions_work() {
    let mut run = engine(false);
    assert_eq!(
        run.world().get::<UiState>(demo::ENTITY).unwrap().text,
        "Score: 0"
    );
    run.step(demo::input("score")).unwrap();
    assert_eq!(
        run.world().get::<UiState>(demo::ENTITY).unwrap().text,
        "Score: 1"
    );
    let element = UiElement {
        anchor: UiAnchor::BottomRight,
        rect: [10., 20., 100., 30.],
        ..Default::default()
    };
    assert_eq!(
        layout_ui(&element, [800., 600.]).unwrap(),
        [690., 550., 100., 30.]
    );
    let bad = UiElement {
        z_index: i32::MIN,
        ..Default::default()
    };
    assert!(validate_ui(&bad).is_err());
    let builder = demo::builder().unwrap();
    let mut scene = demo::scene(&builder, false).unwrap();
    scene
        .entities
        .get_mut(demo::ENTITY)
        .unwrap()
        .components
        .get_mut(UI)
        .unwrap()["action"] = json!("typo");
    assert!(builder.build(scene, 1).is_err());
}
#[test]
fn device_mapping_merges_actions_rescales_deadzones_and_rejects_invalid_samples() {
    let map = InputMap {
        pointer_lock: false,
        bindings: vec![
            InputBinding::Keyboard {
                code: "KeyD".into(),
                action: "move".into(),
                value: 1.,
            },
            InputBinding::Keyboard {
                code: "KeyA".into(),
                action: "move".into(),
                value: -1.,
            },
            InputBinding::GamepadAxis {
                gamepad: 0,
                axis: 0,
                action: "move".into(),
                deadzone: 0.2,
                scale: 1.,
            },
            InputBinding::MouseAxis {
                axis: MouseAxis::X,
                action: "look".into(),
                sensitivity: 0.01,
            },
        ],
    };
    let sample = InputSample {
        keys: BTreeSet::from(["KeyD".into(), "KeyA".into()]),
        mouse_delta: [50., 0.],
        gamepads: vec![GamepadSample {
            buttons: vec![],
            axes: vec![0.6],
        }],
        ..Default::default()
    };
    let input = map_input(&map, &sample).unwrap();
    assert!((input.action("move") - 0.5).abs() < 0.00001);
    assert_eq!(input.action("look"), 0.5);
    let mut bad = sample.clone();
    bad.gamepads[0].axes[0] = f32::NAN;
    assert!(map_input(&map, &bad).is_err());
    let invalid = InputMap {
        pointer_lock: false,
        bindings: vec![InputBinding::GamepadAxis {
            gamepad: 0,
            axis: 0,
            action: "move".into(),
            deadzone: 1.,
            scale: 1.,
        }],
    };
    assert!(validate_input_map(&invalid).is_err());
}
#[test]
fn malformed_animation_and_spatial_audio_dependencies_fail_before_startup() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let mut scene = engine_model::Scene {
        schema_version: 1,
        id: "70000000-0000-4000-8000-000000000000".into(),
        label: "Invalid".into(),
        entities: BTreeMap::new(),
    };
    scene.entities.insert(
        demo::ENTITY.into(),
        engine_model::EntityDef {
            label: "Audio".into(),
            parent: None,
            components: BTreeMap::from([(
                AUDIO_SOURCE.into(),
                json!({"asset":"a".repeat(64),"spatial":true}),
            )]),
        },
    );
    assert!(builder.build(scene, 0).is_err());
    let clip = AnimationClip {
        duration_ticks: 6,
        looped: false,
        autoplay: true,
        tracks: vec![AnimationTrack {
            property: AnimationProperty::Translation,
            keys: vec![Keyframe {
                tick: 1,
                value: vec![0.; 3],
            }],
        }],
        markers: vec![],
    };
    assert!(validate_animation(&clip).is_err());
}

#[test]
fn ui_binding_rejects_oversized_repetition_before_expansion() {
    let element = UiElement {
        binding: Some(UiBinding {
            resource: "demo.large@1".into(),
            pointer: "/text".into(),
            format: "{value}".repeat(500),
        }),
        ..Default::default()
    };
    assert!(
        resolve_ui_text(
            &element,
            Some(&serde_json::json!({"text":"x".repeat(8192)}))
        )
        .is_err()
    );
    assert_eq!(
        resolve_ui_text(&element, Some(&serde_json::json!({"text":"ok"})))
            .unwrap()
            .len(),
        1000
    );
}

fn spawn_feature_entity(
    world: &mut engine_core::EngineWorld,
    context: &engine_core::TickContext,
) -> Result<(), String> {
    if context.tick != 0 {
        return Ok(());
    }
    world.spawn(demo::ENTITY,engine_model::EntityDef{label:"Spawned features".into(),parent:None,components:BTreeMap::from([
        ("engine.transform3d@1".into(),json!(Transform::default())),
        (ANIMATION.into(),json!({"duration_ticks":10,"autoplay":true,"tracks":[{"property":"translation","keys":[{"tick":0,"value":[0,0,0]},{"tick":10,"value":[10,0,0]}]}]})),
        (AUDIO_SOURCE.into(),json!({"asset":"a".repeat(64),"autoplay":true,"duration_ticks":10})),
        (UI.into(),json!({"kind":"button","text":"Spawned","action":"score"})),
        (INPUT_MAP.into(),json!({"bindings":[{"kind":"keyboard","code":"Space","action":"score","value":1}]})),
    ])})
}
fn spawn_then_control(
    world: &mut engine_core::EngineWorld,
    context: &engine_core::TickContext,
) -> Result<(), String> {
    spawn_feature_entity(world, context)?;
    if context.tick == 0 {
        pause_animation(world, demo::ENTITY)?;
        seek_animation(world, demo::ENTITY, 4)?;
        play_animation(world, demo::ENTITY)?;
        pause_audio(world, demo::ENTITY)?;
        seek_audio(world, demo::ENTITY, 4)?;
        play_audio(world, demo::ENTITY)?;
    }
    Ok(())
}
fn spawn_with_bad_action(
    world: &mut engine_core::EngineWorld,
    context: &engine_core::TickContext,
) -> Result<(), String> {
    spawn_feature_entity(world, context)?;
    if context.tick == 0 {
        world.get_mut::<UiElement>(demo::ENTITY).unwrap().action = Some("unregistered".into());
    }
    Ok(())
}
#[test]
fn dynamic_features_initialize_before_or_after_updates_and_survive_checkpoint() {
    for late in [false, true] {
        let mut builder = demo::builder().unwrap();
        let mut scene = demo::scene(&builder, false).unwrap();
        scene.entities.clear();
        let mut descriptor = engine_core::SystemDescriptor::new("demo.spawn");
        for name in ["features.animation", "features.audio", "features.ui"] {
            descriptor = if late {
                descriptor.after(name)
            } else {
                descriptor.before(name)
            };
        }
        builder
            .add_system(descriptor, spawn_feature_entity)
            .unwrap();
        let mut run = builder.build(scene, 7).unwrap();
        run.step(InputState::default()).unwrap();
        if late {
            assert!(run.world().get::<AnimationState>(demo::ENTITY).is_none());
            assert!(run.world().get::<AudioState>(demo::ENTITY).is_none());
            assert!(run.world().get::<UiState>(demo::ENTITY).is_none());
        }
        let checkpoint =
            serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap())
                .unwrap();
        run.advance(3, InputState::default()).unwrap();
        let expected = run.snapshot().unwrap();
        let ticks = if late { 3 } else { 4 };
        assert_eq!(
            run.world()
                .get::<AnimationState>(demo::ENTITY)
                .unwrap()
                .position_ticks,
            ticks
        );
        assert_eq!(
            run.world()
                .get::<AudioState>(demo::ENTITY)
                .unwrap()
                .position_ticks,
            ticks as u64
        );
        assert_eq!(
            run.world().get::<UiState>(demo::ENTITY).unwrap().text,
            "Spawned"
        );
        run.restore(checkpoint).unwrap();
        run.advance(3, InputState::default()).unwrap();
        assert_eq!(run.snapshot().unwrap(), expected);
    }
}
#[test]
fn freshly_spawned_controls_initialize_immediately_and_late_action_typos_fail() {
    for invalid in [false, true] {
        let mut builder = demo::builder().unwrap();
        let mut scene = demo::scene(&builder, false).unwrap();
        scene.entities.clear();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("demo.spawn")
                    .after("features.animation")
                    .after("features.audio")
                    .after("features.ui"),
                if invalid {
                    spawn_with_bad_action
                } else {
                    spawn_then_control
                },
            )
            .unwrap();
        let mut run = builder.build(scene, 7).unwrap();
        let result = run.step(InputState::default());
        if invalid {
            assert!(result.unwrap_err().contains("unregistered"));
        } else {
            result.unwrap();
            assert_eq!(
                run.world()
                    .get::<AnimationState>(demo::ENTITY)
                    .unwrap()
                    .position_ticks,
                4
            );
            assert_eq!(
                run.world()
                    .get::<AudioState>(demo::ENTITY)
                    .unwrap()
                    .position_ticks,
                4
            );
            run.step(InputState::default()).unwrap();
            assert_eq!(
                run.world()
                    .get::<AnimationState>(demo::ENTITY)
                    .unwrap()
                    .position_ticks,
                5
            );
        }
    }
}

#[test]
fn numeric_ui_bindings_are_readable_and_support_bounded_explicit_precision() {
    let mut element = UiElement {
        binding: Some(UiBinding {
            resource: "demo.stats@1".into(),
            pointer: "/value".into(),
            format: "Speed {value}".into(),
        }),
        ..Default::default()
    };
    assert_eq!(
        resolve_ui_text(&element, Some(&json!({"value": 0.1_f32}))).unwrap(),
        "Speed 0.1"
    );
    assert_eq!(
        resolve_ui_text(&element, Some(&json!({"value": 0.123456789_f64}))).unwrap(),
        "Speed 0.123456789"
    );
    element.binding.as_mut().unwrap().format = "{value:.2} / {value:.0}".into();
    validate_ui(&element).unwrap();
    assert_eq!(
        resolve_ui_text(&element, Some(&json!({"value": 12.345}))).unwrap(),
        "12.35 / 12"
    );
    assert!(resolve_ui_text(&element, Some(&json!({"value": "12"}))).is_err());
    for invalid in ["{value:.7}", "{value:.99}", "{value:x}", "{value"] {
        element.binding.as_mut().unwrap().format = invalid.into();
        assert!(validate_ui(&element).is_err(), "{invalid}");
    }
}

#[test]
fn edge_center_anchors_use_axis_specific_margins_and_offsets() {
    for (anchor, expected) in [
        (UiAnchor::TopCenter, [360., 20., 100., 30.]),
        (UiAnchor::BottomCenter, [360., 550., 100., 30.]),
        (UiAnchor::CenterLeft, [10., 305., 100., 30.]),
        (UiAnchor::CenterRight, [690., 305., 100., 30.]),
    ] {
        let mut element = UiElement {
            anchor,
            rect: [10., 20., 100., 30.],
            ..Default::default()
        };
        assert_eq!(layout_ui(&element, [800., 600.]).unwrap(), expected);
        element.fit_viewport = true;
        let rect = layout_ui(&element, [40., 50.]).unwrap();
        assert!(
            rect[0] >= 0. && rect[1] >= 0. && rect[0] + rect[2] <= 40. && rect[1] + rect[3] <= 50.
        );
    }
}

#[test]
fn hud_labels_share_one_resource_projection_per_update() {
    use serde::{Deserialize, Serialize, Serializer};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SERIALIZATIONS: AtomicUsize = AtomicUsize::new(0);
    #[derive(Clone, Deserialize)]
    struct Hud {
        value: u32,
    }
    impl Serialize for Hud {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            SERIALIZATIONS.fetch_add(1, Ordering::Relaxed);
            json!({"value":self.value}).serialize(serializer)
        }
    }
    fn measure(count: usize) -> usize {
        let mut builder = EngineBuilder::new();
        builder
            .register_resource("test.hud@1", Hud { value: 7 }, |_| Ok(()))
            .unwrap();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let mut scene: engine_model::Scene = serde_json::from_value(json!({"schema_version":1,"id":"70000000-0000-4000-8000-000000000099","label":"HUD","entities":{}})).unwrap();
        for index in 0..count {
            scene.entities.insert(format!("70000000-0000-4000-8000-{index:012}"), engine_model::EntityDef {
                label: "Label".into(), parent: None,
                components: BTreeMap::from([(UI.into(), json!({"binding":{"resource":"test.hud@1","pointer":"/value","format":"{value}"}}))]),
            });
        }
        let mut engine = builder.build(scene, 17).unwrap();
        SERIALIZATIONS.store(0, Ordering::Relaxed);
        engine.step(InputState::default()).unwrap();
        let calls = SERIALIZATIONS.load(Ordering::Relaxed);
        assert!(calls > 0);
        assert!(
            engine
                .world()
                .iter::<UiState>()
                .all(|(_, state)| state.text == "7")
        );
        calls
    }
    assert_eq!(measure(1), measure(32));
}

#[test]
fn focused_animation_owns_only_clips_and_preserves_full_bundle_boundaries() {
    let mut types = EngineBuilder::new();
    types.add_plugin(AnimationTypesPlugin).unwrap();
    assert!(types.catalog()["systems"].as_array().unwrap().is_empty());
    let mut focused = EngineBuilder::new();
    focused.add_plugin(AnimationPlugin).unwrap();
    let catalog = focused.catalog();
    assert_eq!(catalog["systems"].as_array().unwrap().len(), 1);
    assert_eq!(catalog["systems"][0]["name"], "features.animation");
    for absent in [RIG, SEQUENCE, UI, INPUT_MAP, AUDIO_SOURCE, PARTICLE_EMITTER] {
        assert!(!focused.model_registry().contains(absent), "{absent}");
    }
    let mut full = EngineBuilder::new();
    full.add_plugin(FeaturesPlugin).unwrap();
    for component in [ANIMATION, ANIMATION_STATE] {
        assert_eq!(
            types.catalog()["components"][component],
            full.catalog()["components"][component]
        );
        assert_eq!(
            catalog["components"][component],
            full.catalog()["components"][component]
        );
    }
    assert!(types.add_plugin(AnimationPlugin).is_err());
    assert!(focused.add_plugin(FeaturesPlugin).is_err());
    assert_eq!(catalog, focused.catalog());
    assert!(full.add_plugin(AnimationPlugin).is_err());
}

#[test]
fn focused_animation_validates_targets_and_rejects_invalid_saved_position() {
    let builder = demo::builder_with_animation(true).unwrap();
    let scene = demo::scene(&builder, true).unwrap();
    let mut bad = scene.clone();
    bad.entities
        .get_mut(demo::ENTITY)
        .unwrap()
        .components
        .remove("engine.material@1");
    let error = builder.clone().build(bad, 7).err().unwrap();
    assert!(error.contains("lacks its target component"), "{error}");
    let run = builder.build(scene, 7).unwrap();
    let before = run.checkpoint().unwrap();
    let mut forged = before.clone();
    forged
        .scene
        .entities
        .get_mut(demo::ENTITY)
        .unwrap()
        .components
        .get_mut(ANIMATION_STATE)
        .unwrap()["position_ticks"] = json!(7);
    assert!(run.restored_candidate(forged).is_err());
    assert_eq!(run.checkpoint().unwrap(), before);
}

#[test]
fn admitting_an_animated_entity_initializes_only_its_new_playback() {
    const NEW: &str = "70000000-0000-4000-8000-000000000013";
    for focused in [false, true] {
        let builder = demo::builder_with_animation(focused).unwrap();
        let scene = demo::scene(&builder, true).unwrap();
        let mut run = builder.build(scene, 7).unwrap();
        run.advance(3, InputState::default()).unwrap();
        let admitted = run
            .edited_candidate(|world| {
                pause_animation(world, demo::ENTITY)?;
                world
                    .get_mut::<Transform>(demo::ENTITY)
                    .unwrap()
                    .translation = [42., 0., 0.];
                world.spawn(
                    NEW,
                    engine_model::EntityDef {
                        label: "Admitted clip".into(),
                        parent: None,
                        components: [
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                ANIMATION.into(),
                                json!({"duration_ticks":4,"tracks":[{
                                    "property":"translation","keys":[{"tick":0,"value":[9,0,0]}]
                                }]}),
                            ),
                        ]
                        .into(),
                    },
                )
            })
            .unwrap();
        let world = admitted.world();
        let retained = world.get::<AnimationState>(demo::ENTITY).unwrap();
        assert!(!retained.playing);
        assert_eq!(retained.position_ticks, 3);
        assert_eq!(
            world.get::<Transform>(demo::ENTITY).unwrap().translation[0],
            42.
        );
        assert!(world.get::<AnimationState>(NEW).unwrap().playing);
        assert_eq!(world.get::<Transform>(NEW).unwrap().translation[0], 9.);
    }
}

#[test]
fn default_features_and_animation_plugins_register_and_run_animation_lod() {
    for full in [false, true] {
        let mut types = EngineBuilder::new();
        let mut runtime = EngineBuilder::new();
        if full {
            types.add_plugin(FeaturesTypesPlugin).unwrap();
            runtime.add_plugin(FeaturesPlugin).unwrap();
        } else {
            types.add_plugin(AnimationTypesPlugin).unwrap();
            runtime.add_plugin(AnimationPlugin).unwrap();
        }
        for builder in [&types, &runtime] {
            let catalog = builder.catalog();
            assert!(catalog["components"][ANIMATION_LOD].is_object());
            assert!(catalog["components"][ANIMATION_LOD_STATE].is_object());
            assert!(
                catalog["resources"].get(ANIMATION_LOD_FOCUS).is_some(),
                "expected {ANIMATION_LOD_FOCUS} in catalog resources: {}",
                catalog["resources"]
            );
        }
    }

    // Verify end-to-end runtime LOD decimation under default FeaturesPlugin.
    let rig_id = "70000000-0000-4000-8000-000000000091";
    let joint_id = "70000000-0000-4000-8000-000000000092";
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "70000000-0000-4000-8000-000000000090",
        "label": "Default AnimationLod integration",
        "entities": {
            rig_id: {
                "label": "LodRig",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [150.0, 0.0, 0.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                    "engine.rig@1": {
                        "autoplay": "walk",
                        "clips": {
                            "walk": {
                                "duration_ticks": 30,
                                "looped": true,
                                "tracks": [{
                                    "joint": "root",
                                    "property": "translation",
                                    "keys": [
                                        {"tick": 0, "value": [0.0, 0.0, 0.0]},
                                        {"tick": 30, "value": [2.0, 0.0, 0.0]}
                                    ]
                                }]
                            }
                        }
                    },
                    "engine.animation_lod@1": {}
                }
            },
            joint_id: {
                "label": "RootJoint",
                "parent": rig_id,
                "components": {
                    "engine.transform3d@1": {"translation": [0.0, 0.0, 0.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                    "engine.joint@1": {
                        "rig": rig_id,
                        "name": "root",
                        "rest": {"translation": [0.0, 0.0, 0.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]}
                    }
                }
            }
        }
    }))
    .unwrap();

    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let engine = builder.build(scene, 7).unwrap();
    let mut engine = engine
        .edited_candidate(|world| {
            *world.resource_mut::<AnimationLodFocus>().unwrap() =
                AnimationLodFocus::single([0.0, 0.0, 0.0]);
            Ok(())
        })
        .unwrap();
    engine.advance(4, InputState::default()).unwrap();

    let lod_state = engine.world().get::<AnimationLodState>(rig_id).unwrap();
    assert_eq!(lod_state.tier, AnimationLodTier::Frozen);
    assert!(lod_state.pose_evals_skipped > 0);
    // Clip clock still advances every tick even while Frozen.
    assert_eq!(
        engine
            .world()
            .get::<RigState>(rig_id)
            .unwrap()
            .position_ticks,
        4
    );

    // Scene validator rejects AnimationLod without Rig on the same entity.
    let orphan_scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "70000000-0000-4000-8000-000000000099",
        "label": "Orphan AnimationLod",
        "entities": {
            rig_id: {
                "label": "NoRig",
                "parent": null,
                "components": {
                    "engine.animation_lod@1": {}
                }
            }
        }
    }))
    .unwrap();
    let mut check_builder = EngineBuilder::new();
    check_builder.add_plugin(FeaturesPlugin).unwrap();
    assert!(check_builder.build(orphan_scene, 1).is_err());
}
