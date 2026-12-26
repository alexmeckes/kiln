#[path = "../examples/support/rig_demo.rs"]
mod demo;
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use serde_json::json;
fn engine() -> engine_core::Engine {
    let builder = demo::builder().unwrap();
    let scene = demo::scene(&builder).unwrap();
    builder.build(scene, 29).unwrap()
}

#[test]
fn digest_tracks_unsampled_key_edits_at_the_same_tick() {
    let original = engine();
    let checkpoint = original.checkpoint().unwrap();
    let before = original.snapshot().unwrap();
    assert_eq!(original.state_hash().unwrap(), before.state_hash);
    // The idle pose does not sample the strike clip. Editing its last key must
    // change the digest even when no current transform or clock changes.
    let mut edited = original
        .edited_candidate(|world| {
            let rig = world.get_mut::<Rig>(demo::ROOT).unwrap();
            let key = rig.clips.get_mut("strike").unwrap().tracks[0]
                .keys
                .last_mut()
                .unwrap();
            key.value = vec![0.1, 7., -0.0];
            Ok(())
        })
        .unwrap();
    let changed = edited.snapshot().unwrap();
    assert_eq!(changed.tick, before.tick);
    assert_eq!(changed.entities, before.entities);
    assert_ne!(changed.state_hash, before.state_hash);
    assert_eq!(edited.state_hash().unwrap(), changed.state_hash);
    edited.restore(checkpoint).unwrap();
    assert_eq!(edited.state_hash().unwrap(), before.state_hash);
    assert_eq!(edited.snapshot().unwrap(), before);
}

#[test]
fn orthographic_follow_camera_keeps_extent_through_orbit_and_restore() {
    let builder = demo::builder().unwrap();
    let mut scene = demo::scene(&builder).unwrap();
    let camera = scene
        .entities
        .get_mut(demo::CAMERA)
        .unwrap()
        .components
        .get_mut(FOLLOW_CAMERA)
        .unwrap();
    camera["projection"] = json!("orthographic");
    camera["ortho_height"] = json!(15.);
    let mut run = builder.build(scene, 29).unwrap();
    let saved = run.checkpoint().unwrap();
    run.advance(10, demo::input(&[("move", 1.), ("orbit", 1.)]))
        .unwrap();
    let expected = run.checkpoint().unwrap();
    let view = follow_camera_view(run.world()).unwrap().unwrap();
    assert_eq!(view.projection, FollowCameraProjection::Orthographic);
    assert_eq!(view.ortho_height, 15.);
    run.restore(saved).unwrap();
    run.advance(10, demo::input(&[("move", 1.), ("orbit", 1.)]))
        .unwrap();
    assert_eq!(run.checkpoint().unwrap(), expected);
    assert_eq!(
        FollowCamera::default().projection,
        FollowCameraProjection::Perspective
    );
    for height in [0., 4001., f32::NAN] {
        assert!(
            validate_follow_camera(&FollowCamera {
                target: demo::ROOT.into(),
                ortho_height: height,
                ..Default::default()
            })
            .is_err()
        );
    }
}

#[test]
fn orphan_joints_still_receive_hierarchy_diagnostics_without_any_rig() {
    let builder = demo::builder().unwrap();
    let mut source = demo::scene(&builder).unwrap();
    for entity in source.entities.values_mut() {
        entity.components.remove(RIG);
    }
    let errors = source.validate_with_registry(builder.model_registry());
    assert!(errors.iter().any(|error| error.code == "rig_hierarchy"));
}
#[test]
fn blend_interruption_captures_visible_pose_and_restores_untracked_channels() {
    let mut run = engine();
    run.step(demo::input(&[("run", 1.)])).unwrap();
    assert_eq!(
        run.world().get::<Transform>(demo::HIP).unwrap().translation[1],
        1.25
    );
    run.step(InputState::default()).unwrap();
    assert_eq!(
        run.world().get::<Transform>(demo::HIP).unwrap().translation[1],
        2.
    );
    run.step(demo::input(&[("idle", 1.)])).unwrap();
    let state = run.world().get::<RigState>(demo::ROOT).unwrap();
    assert_eq!(
        state.blend.as_ref().unwrap().from_pose["hip"].translation[1],
        2.
    );
    assert_eq!(
        run.world().get::<Transform>(demo::HIP).unwrap().translation[1],
        1.75
    );
    run.advance(3, InputState::default()).unwrap();
    assert!(
        run.world()
            .get::<RigState>(demo::ROOT)
            .unwrap()
            .blend
            .is_none()
    );
    assert_eq!(
        run.world().get::<Transform>(demo::HAND).unwrap().rotation,
        [0., 0., 0., 1.]
    );
    assert_eq!(
        run.world().get::<Transform>(demo::HAND).unwrap().scale,
        [1.; 3]
    );
}
#[test]
fn longer_fade_holds_one_shot_endpoint_and_emits_marker_and_finish_once() {
    let mut run = engine();
    run.step(demo::input(&[("strike", 1.)])).unwrap();
    run.advance(2, InputState::default()).unwrap();
    assert!(run.world().get::<RigState>(demo::ROOT).unwrap().playing);
    assert_eq!(
        run.world()
            .get::<RigState>(demo::ROOT)
            .unwrap()
            .position_ticks,
        3
    );
    run.advance(5, InputState::default()).unwrap();
    assert!(!run.world().get::<RigState>(demo::ROOT).unwrap().playing);
    assert_eq!(
        run.world().get::<Transform>(demo::HIP).unwrap().translation,
        [0., 7., 0.]
    );
    run.advance(10, InputState::default()).unwrap();
    assert_eq!(
        run.world()
            .events()
            .iter()
            .filter(|e| e.kind == "rig.marker" && e.message == "impact")
            .count(),
        1
    );
    assert_eq!(
        run.world()
            .events()
            .iter()
            .filter(|e| e.kind == "rig.finished")
            .count(),
        1
    );
}
#[test]
fn pause_seek_loop_and_json_checkpoint_replay_preserve_all_state() {
    let mut run = engine();
    run.step(demo::input(&[("run", 1.), ("move", 1.), ("orbit", 1.)]))
        .unwrap();
    run.step(demo::input(&[("pause", 1.)])).unwrap();
    let before = run.world().get::<RigState>(demo::ROOT).unwrap().clone();
    run.advance(3, InputState::default()).unwrap();
    assert_eq!(run.world().get::<RigState>(demo::ROOT).unwrap(), &before);
    run.step(demo::input(&[("seek", 1.)])).unwrap();
    assert_eq!(
        run.world().get::<Transform>(demo::HIP).unwrap().translation[1],
        3.
    );
    assert!(
        run.world()
            .get::<RigState>(demo::ROOT)
            .unwrap()
            .blend
            .is_none()
    );
    run.step(demo::input(&[("resume", 1.)])).unwrap();
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    run.advance(
        71,
        demo::input(&[("move", 0.3), ("orbit", 1.), ("pitch", 1.)]),
    )
    .unwrap();
    let expected = run.snapshot().unwrap();
    assert_eq!(
        run.world()
            .get::<FollowCameraState>(demo::CAMERA)
            .unwrap()
            .pitch,
        1.3
    );
    assert!(run.world().get::<RigState>(demo::ROOT).unwrap().cycles > 0);
    run.restore(checkpoint).unwrap();
    run.advance(
        71,
        demo::input(&[("move", 0.3), ("orbit", 1.), ("pitch", 1.)]),
    )
    .unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
}
#[test]
fn follow_camera_smooths_after_movement_and_holds_view_when_target_despawns() {
    let mut run = engine();
    run.step(demo::input(&[("move", 1.)])).unwrap();
    assert_eq!(
        follow_camera_view(run.world()).unwrap().unwrap().target,
        [0.075, 1., 0.]
    );
    let view = follow_camera_view(run.world()).unwrap();
    run.step(demo::input(&[("remove_target", 1.), ("orbit", 1.)]))
        .unwrap();
    run.advance(5, demo::input(&[("orbit", 1.)])).unwrap();
    assert_eq!(follow_camera_view(run.world()).unwrap(), view);
    let checkpoint = run.checkpoint().unwrap();
    run.restore(checkpoint).unwrap();
}
#[test]
fn rig_schema_rejects_missing_joints_duplicate_names_and_dual_transform_authority() {
    for kind in ["missing", "duplicate", "self_animation"] {
        let builder = demo::builder().unwrap();
        let mut scene = demo::scene(&builder).unwrap();
        match kind {
            "missing" => {
                scene.entities.remove(demo::HAND);
            }
            "duplicate" => {
                scene
                    .entities
                    .get_mut(demo::HAND)
                    .unwrap()
                    .components
                    .get_mut(JOINT)
                    .unwrap()["name"] = json!("hip");
            }
            _ => {
                scene.entities.get_mut(demo::HAND).unwrap().components.insert(ANIMATION.into(), json!({
                "duration_ticks":1,"tracks":[{"property":"translation","keys":[{"tick":0,"value":[0,0,0]}]}]
            }));
            }
        }
        assert!(builder.build(scene, 0).is_err(), "{kind}");
    }
}
#[test]
fn playback_restore_rejects_unknown_clip_out_of_range_position_and_incomplete_blend() {
    for kind in ["clip", "position", "blend"] {
        let builder = demo::builder().unwrap();
        let mut scene = demo::scene(&builder).unwrap();
        let mut state =
            json!({"clip":"run","playing":true,"position_ticks":0,"cycles":0,"blend":null});
        match kind {
            "clip" => state["clip"] = json!("missing"),
            "position" => state["position_ticks"] = json!(5),
            _ => {
                state["blend"] = json!({"duration_ticks":3,"elapsed_ticks":1,"from_pose":{"hip":Transform::default()}})
            }
        }
        scene
            .entities
            .get_mut(demo::ROOT)
            .unwrap()
            .components
            .insert(RIG_STATE.into(), state);
        assert!(builder.build(scene, 0).is_err(), "{kind}");
    }
}
#[test]
fn camera_rejects_invalid_projection_unknown_actions_and_multiple_active_views() {
    let mut camera = FollowCamera {
        target: demo::ROOT.into(),
        ..Default::default()
    };
    camera.near = camera.far;
    assert!(validate_follow_camera(&camera).is_err());
    for kind in ["action", "second"] {
        let builder = demo::builder().unwrap();
        let mut scene = demo::scene(&builder).unwrap();
        if kind == "action" {
            scene
                .entities
                .get_mut(demo::CAMERA)
                .unwrap()
                .components
                .get_mut(FOLLOW_CAMERA)
                .unwrap()["yaw_action"] = json!("missing");
        } else {
            scene
                .entities
                .get_mut(demo::ROOT)
                .unwrap()
                .components
                .insert(
                    "engine.camera2d@1".into(),
                    json!({"height":10,"minimum_width":10}),
                );
        }
        assert!(builder.build(scene, 0).is_err());
    }
}
#[test]
fn rig_and_camera_catalog_are_discoverable_and_prefab_references_remap() {
    let builder = demo::builder().unwrap();
    let scene = demo::scene(&builder).unwrap();
    let catalog = builder.catalog();
    assert_eq!(
        catalog["components"][JOINT]["entity_references"],
        json!(["/rig"])
    );
    assert_eq!(
        catalog["components"][FOLLOW_CAMERA]["entity_references"],
        json!(["/target", "/obstruction/exclude"])
    );
    let template = PrefabTemplate {
        schema_version: 1,
        id: scene.id.clone(),
        label: scene.label,
        entities: scene.entities,
    };
    let instance = PrefabInstance {
        id: "71000000-0000-4000-8000-000000000010".into(),
        template_id: template.id.clone(),
        parent: None,
        transform: Transform::default(),
        source: None,
        overrides: vec![],
    };
    let expanded = expand_prefab(&template, &instance, builder.model_registry()).unwrap();
    let root = &expanded.entity_map[demo::ROOT];
    let hand = &expanded.entity_map[demo::HAND];
    let camera = &expanded.entity_map[demo::CAMERA];
    assert_eq!(
        expanded.entities[hand].components[JOINT]["rig"],
        json!(root)
    );
    assert_eq!(
        expanded.entities[camera].components[FOLLOW_CAMERA]["target"],
        json!(root)
    );
}
#[test]
fn valid_late_spawn_initializes_next_tick_and_is_checkpointable_in_between() {
    let source_builder = demo::builder().unwrap();
    let mut scene = demo::scene(&source_builder).unwrap();
    scene.entities.clear();
    let mut builder = EngineBuilder::new();
    builder.register_action("orbit", "orbit", -1., 1.).unwrap();
    builder.register_action("pitch", "pitch", -1., 1.).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("spawn.late").after("features.follow_camera"),
            move |world, _| {
                if !world.contains(demo::ROOT) {
                    let builder = demo::builder()?;
                    let source = demo::scene(&builder)?;
                    world.spawn_batch(source.entities)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(scene, 0).unwrap();
    run.step(InputState::default()).unwrap();
    assert!(run.world().get::<RigState>(demo::ROOT).is_none());
    let checkpoint = run.checkpoint().unwrap();
    run.step(InputState::default()).unwrap();
    let expected = run.snapshot().unwrap();
    run.restore(checkpoint).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
}

#[test]
fn imported_rig_key_budget_accepts_dense_clips_and_rejects_over_budget_without_caching() {
    let clip = |duration_ticks: u32, tracks: usize, keys: usize| {
        let key_template: Vec<Keyframe> = (0..keys)
            .map(|tick| Keyframe {
                tick: tick as u32,
                value: vec![0., tick as f32 * 0.001, 0.],
            })
            .collect();
        RigClip {
            duration_ticks,
            looped: true,
            tracks: (0..tracks)
                .map(|index| JointTrack {
                    joint: format!("node_{index}"),
                    property: AnimationProperty::Translation,
                    keys: key_template.clone(),
                })
                .collect(),
            markers: vec![],
        }
    };
    let dense = Rig {
        autoplay: None,
        clips_asset: None,
        clips: [("run".into(), clip(4096, 33, 4096))].into(),
    };
    validate_rig(&dense).unwrap();

    const KEYS_PER_TRACK: usize = 16_384;
    let over_budget_tracks = (engine_animation::MAX_RIG_KEYS / KEYS_PER_TRACK) + 1;
    let excessive = Rig {
        autoplay: None,
        clips_asset: None,
        clips: [(
            "run".into(),
            clip(KEYS_PER_TRACK as u32, over_budget_tracks, KEYS_PER_TRACK),
        )]
        .into(),
    };
    let expected_cap = engine_animation::MAX_RIG_KEYS.to_string();
    assert!(
        validate_rig(&excessive)
            .unwrap_err()
            .contains(&expected_cap)
    );
}

#[test]
fn follow_camera_validation_names_offending_field_with_preserved_prefix() {
    let base = || FollowCamera {
        target: demo::ROOT.into(),
        ..Default::default()
    };
    type CameraCase = (&'static str, fn(&mut FollowCamera));
    let cases: [CameraCase; 13] = [
        ("target", |c| c.target = "not-a-uuid".into()),
        ("offset", |c| c.offset = [20000., 0., 0.]),
        ("distance", |c| c.distance = 0.0),
        ("yaw", |c| c.yaw = 200000.),
        ("min_pitch", |c| c.min_pitch = -2.0),
        ("max_pitch", |c| c.max_pitch = 2.0),
        ("min_pitch", |c| {
            c.min_pitch = 0.8;
            c.max_pitch = 0.2;
        }),
        ("pitch", |c| c.pitch = 1.4),
        ("follow_factor", |c| c.follow_factor = 0.0),
        ("orbit_speed", |c| c.orbit_speed = 0.0),
        ("fov_y", |c| c.fov_y = 0.0),
        ("ortho_height", |c| c.ortho_height = 0.0),
        ("far", |c| c.far = c.near),
    ];
    for (field, mutate) in cases {
        let mut camera = base();
        mutate(&mut camera);
        let err = validate_follow_camera(&camera).unwrap_err();
        assert!(
            err.starts_with("Follow camera settings exceed"),
            "missing prefix for {field}: {err}"
        );
        assert!(
            err.contains(field),
            "expected field `{field}` in error: {err}"
        );
    }
    let mut bad_near = base();
    bad_near.near = 0.0;
    let err = validate_follow_camera(&bad_near).unwrap_err();
    assert!(err.starts_with("Follow camera settings exceed"));
    assert!(err.contains("near"), "{err}");

    let mut bad_action = base();
    bad_action.yaw_action = Some(String::new());
    let err = validate_follow_camera(&bad_action).unwrap_err();
    assert!(err.starts_with("Follow camera actions require bounded names"));
    assert!(err.contains("yaw_action"), "{err}");
}
