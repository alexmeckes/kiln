use super::*;

fn frame(tick: u64, entries: &[(&str, Option<&str>, Transform)]) -> PoseFrame {
    PoseFrame {
        tick,
        epoch: 0,
        reset_epoch: 0,
        joint_owners: BTreeMap::new(),
        camera_target: None,
        poses: entries
            .iter()
            .map(|(id, parent, transform)| {
                (
                    id.to_string(),
                    LocalPose {
                        generation: 0,
                        transform_present: true,
                        version: 0,
                        parent: parent.map(str::to_owned),
                        transform: transform.clone(),
                    },
                )
            })
            .collect(),
        joints: BTreeMap::new(),
        sprite_skins: BTreeMap::new(),
        sprite_batches: None,
        owners: BTreeMap::new(),
        rides: BTreeMap::new(),
        platforms: BTreeSet::new(),
        camera_id: None,
        camera_override: false,
        camera_protected: false,
        camera_cut: 0,
        camera: None,
    }
}
#[test]
fn remote_buffer_brackets_gaps_preserves_local_prediction_and_composes_children() {
    let make = |tick: u64, x: f32| {
        let mut f = frame(
            tick,
            &[
                (
                    "local",
                    None,
                    Transform {
                        translation: [100., 0., 0.],
                        ..Default::default()
                    },
                ),
                (
                    "remote",
                    None,
                    Transform {
                        translation: [x, 0., 0.],
                        scale: [2., 1., 1.],
                        ..Default::default()
                    },
                ),
                (
                    "joint",
                    Some("remote"),
                    Transform {
                        translation: [1., 0., 0.],
                        ..Default::default()
                    },
                ),
            ],
        );
        f.owners = BTreeMap::from([
            ("local".into(), "alice".into()),
            ("remote".into(), "bob".into()),
        ]);
        f
    };
    let mut n = NetworkPresentation {
        frames: VecDeque::from([make(0, 0.)]),
        cursor: 0.,
        epoch: 0,
        local_reset_epoch: 0,
        peer: "alice".into(),
    };
    n.push(make(6, 6.), 0);
    n.cursor = 3.;
    let mut live = make(8, 99.);
    n.sample(&mut live);
    assert_eq!(live.poses["remote"].transform.translation[0], 3.);
    assert_eq!(live.poses["local"].transform.translation[0], 100.);
    assert_eq!(
        interpolate_matrices(&live, &live, 0.).unwrap()["joint"]
            .w_axis
            .x,
        5.
    );
    n.cursor = 20.;
    n.sample(&mut live);
    assert_eq!(live.poses["remote"].transform.translation[0], 6.);
    n.push(make(7, 100.), 1); // Explicit authority presentation discontinuity.
    assert_eq!(n.frames.len(), 1);
    n.sample(&mut live);
    assert_eq!(live.poses["remote"].transform.translation[0], 100.);
    for tick in 8..40 {
        n.push(make(tick, tick as f32), 1);
    }
    assert_eq!(n.frames.len(), 16);
    let count = n.frames.len();
    n.push(make(30, 30.), 1);
    assert_eq!(n.frames.len(), count);
    let mut transferred = make(40, 40.);
    transferred.owners.insert("remote".into(), "alice".into());
    n.push(transferred, 1);
    assert_eq!(n.frames.len(), 16);
}
#[test]
fn network_render_clock_never_rewinds_or_changes_simulation() {
    let make = |tick| frame(tick, &[("r", None, Transform::default())]);
    let mut h = PresentationHistory {
        network: Some(NetworkPresentation {
            frames: VecDeque::from([make(1), make(7)]),
            peer: "alice".into(),
            epoch: 0,
            local_reset_epoch: 0,
            cursor: 1.,
        }),
        ..Default::default()
    };
    h.network_elapsed(0.).unwrap();
    assert_eq!(h.network.as_ref().unwrap().cursor, 4.);
    h.network_elapsed(0.025).unwrap();
    let advanced = h.network.as_ref().unwrap().cursor;
    assert!(advanced > 5.4 && advanced < 5.6);
    h.network_elapsed(0.).unwrap();
    assert_eq!(h.network.as_ref().unwrap().cursor, advanced);
    h.network_elapsed(0.25).unwrap();
    assert_eq!(h.network.as_ref().unwrap().cursor, 7.);
    assert!(h.network_elapsed(f32::NAN).is_err());
    assert!(h.network_elapsed(-0.1).is_err());
    h.network_disconnect();
    assert!(h.network.is_none());
}
#[test]
fn midpoint_recomposes_sheared_hierarchy_and_shortest_rotation() {
    let parent = Transform {
        scale: [2., 1., 1.],
        ..Transform::default()
    };
    let a = Transform::default();
    let b = Transform {
        translation: [2., 0., 0.],
        rotation: Quat::from_rotation_z(1.).to_array(),
        ..Transform::default()
    };
    let previous = frame(
        0,
        &[("p", None, parent.clone()), ("c", Some("p"), a.clone())],
    );
    let current = frame(
        1,
        &[("p", None, parent.clone()), ("c", Some("p"), b.clone())],
    );
    let actual = interpolate_matrices(&previous, &current, 0.5).unwrap()["c"];
    let expected = Mat4::from_scale([2., 1., 1.].into()) * local_matrix(&a, &b, 0.5);
    assert_eq!(actual, expected);
    assert_eq!(actual.w_axis.x, 2.);
    let opposite = Transform {
        rotation: [0., 0., 0., -1.],
        ..a.clone()
    };
    assert_eq!(local_matrix(&a, &opposite, 0.5), Mat4::IDENTITY);
}
#[test]
fn epochs_topology_and_skipped_ticks_are_discontinuities() {
    let a = frame(4, &[("a", None, Transform::default())]);
    let mut b = frame(5, &[("a", None, Transform::default())]);
    assert!(a.compatible(&b));
    b.reset_epoch = 1;
    assert!(!a.compatible(&b));
    b.reset_epoch = 0;
    b.tick = 6;
    assert!(!a.compatible(&b));
    b.tick = 5;
    b.poses.get_mut("a").unwrap().parent = Some("other".into());
    assert!(a.compatible(&b));
    assert!(!a.continuous(&b, "a"));
    assert!(checked_alpha(f32::NAN).is_err());
    assert!(checked_alpha(-0.1).is_err());
    assert!(checked_alpha(1.).is_ok());
}
#[test]
fn composed_camera_continuity_uses_cut_generation_without_live_target() {
    let mut previous = frame(1, &[]);
    let mut current = frame(2, &[]);
    assert!(!previous.camera_continuous(&current));
    current.camera_override = true;
    assert!(previous.camera_continuous(&current));
    previous.camera_override = true;
    current.camera_override = false;
    assert!(previous.camera_continuous(&current));
    current.camera_cut = 1;
    assert!(!previous.camera_continuous(&current));
}

#[cfg(feature = "physics3d")]
#[test]
fn final_camera_protection_holds_completed_view_across_activation_disable_restore_and_cuts() {
    use engine_core::{EngineBuilder, InputState, SystemDescriptor};
    use engine_features::{
        CameraCompositionObstructionConfig, CameraCompositionPlugin, CameraOverrideRequest,
        CameraSource, FeaturesPlugin, FollowCameraProjection,
        camera_composition_obstruction_active, configure_camera_composition_obstruction,
        request_camera_override,
    };
    use engine_model::{EntityDef, Scene};
    use engine_physics::{
        PhysicsCameraCompositionPlugin, PhysicsCameraPlugin, PhysicsPlugin, RigidBody,
    };
    use serde_json::json;
    const TARGET: &str = "24000000-0000-4000-8000-000000000001";
    const CAMERA: &str = "24000000-0000-4000-8000-000000000002";
    const WALL: &str = "24000000-0000-4000-8000-000000000003";
    let entity = |components| EntityDef {
        label: "Camera fixture".into(),
        parent: None,
        components,
    };
    let scene = Scene {
        schema_version: 1,
        id: "24000000-0000-4000-8000-000000000000".into(),
        label: "Final camera presentation".into(),
        entities: [
            (
                TARGET.into(),
                entity([("engine.transform3d@1".into(), json!(Transform::default()))].into()),
            ),
            (
                CAMERA.into(),
                entity(
                    [(
                        "engine.follow_camera@1".into(),
                        json!(FollowCamera {
                            target: TARGET.into(),
                            offset: [0.; 3],
                            pitch: 0.,
                            distance: 7.,
                            follow_factor: 1.,
                            ..Default::default()
                        }),
                    )]
                    .into(),
                ),
            ),
            (
                WALL.into(),
                entity(
                    [
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [0., 0., 3.],
                                scale: [8., 8., 1.],
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.rigid_body@1".into(),
                            json!(RigidBody {
                                kind: "fixed".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.collider@1".into(),
                            json!({"shape":"box","sensor":false}),
                        ),
                    ]
                    .into(),
                ),
            ),
        ]
        .into(),
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(CameraCompositionPlugin).unwrap();
    builder.add_plugin(PhysicsCameraPlugin).unwrap();
    builder.add_plugin(PhysicsCameraCompositionPlugin).unwrap();
    for action in ["protect", "disable", "cut"] {
        builder
            .register_action(action, "Presentation fixture control", 0., 1.)
            .unwrap();
    }
    builder
        .add_system(
            SystemDescriptor::new("presentation_fixture.move").before("features.follow_camera"),
            |world, context| {
                world.get_mut::<Transform>(TARGET).unwrap().translation[0] += 0.25;
                if context.input.action("protect") > 0. || context.input.action("cut") > 0. {
                    configure_camera_composition_obstruction(
                        world,
                        Some(CameraCompositionObstructionConfig::default()),
                    )?;
                }
                if context.input.action("cut") > 0. {
                    let mut view = follow_camera_view(world)?.unwrap();
                    view.target = [10., 0., 0.];
                    view.projection = FollowCameraProjection::Orthographic;
                    request_camera_override(
                        world,
                        CameraOverrideRequest {
                            owner: world.entity_lifetime(TARGET).unwrap(),
                            source: CameraSource::View { view },
                            priority: 10,
                            blend_ticks: 0,
                        },
                    )?;
                }
                Ok(())
            },
        )
        .unwrap();
    // A policy change after sampling is a real saved pending state. This
    // leaves an adjacent protected/unprotected presentation bracket intact.
    builder
        .add_system(
            SystemDescriptor::new("presentation_fixture.disable")
                .after("physics.camera_composition_obstruction"),
            |world, context| {
                if context.input.action("disable") > 0. {
                    configure_camera_composition_obstruction(world, None)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(scene, 1).unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);
    let input = |action: &str| InputState {
        actions: [(action.into(), 1.)].into(),
        ..Default::default()
    };
    let assert_completed = |history: &PresentationHistory, engine: &Engine| {
        let before = engine.checkpoint().unwrap();
        let view = follow_camera_view(engine.world()).unwrap();
        for alpha in [0., 0.5, 1.] {
            assert_eq!(history.camera(engine, alpha).unwrap(), view);
            history.sample(engine, alpha, true).unwrap();
        }
        assert_eq!(
            engine.checkpoint().unwrap(),
            before,
            "Presentation must be read-only"
        );
    };
    engine.step(input("protect")).unwrap();
    history.observe(&engine);
    assert!(camera_composition_obstruction_active(engine.world()));
    assert!(
        follow_camera_view(engine.world())
            .unwrap()
            .unwrap()
            .distance
            < 7.
    );
    assert_completed(&history, &engine);
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    assert_completed(&history, &engine);
    engine.step(input("disable")).unwrap();
    history.observe(&engine);
    assert!(camera_composition_obstruction_active(engine.world()));
    assert_completed(&history, &engine);
    let pending = engine.checkpoint().unwrap();
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    assert!(!camera_composition_obstruction_active(engine.world()));
    assert!(history.pair(&engine, 0.).unwrap().0.camera_protected);
    assert_completed(&history, &engine);
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    let a = history.camera(&engine, 0.).unwrap().unwrap();
    let b = history.camera(&engine, 1.).unwrap().unwrap();
    assert_ne!(
        a.target, b.target,
        "Ordinary interpolation resumes after the disabled bracket"
    );
    assert_eq!(
        history.camera(&engine, 0.5).unwrap().unwrap().target[0],
        (a.target[0] + b.target[0]) * 0.5
    );
    engine.restore(pending).unwrap();
    history.snap(&engine);
    assert_completed(&history, &engine);
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    assert_completed(&history, &engine);
    engine.step(input("cut")).unwrap();
    history.observe(&engine);
    assert_completed(&history, &engine);
    assert_eq!(
        follow_camera_view(engine.world())
            .unwrap()
            .unwrap()
            .projection,
        FollowCameraProjection::Orthographic
    );
}

#[test]
fn impulse_only_camera_snaps_when_base_target_is_recreated() {
    use engine_core::{EngineBuilder, InputState, SystemDescriptor};
    use engine_features::{
        CameraCompositionPlugin, CameraImpulseRequest, FeaturesPlugin, FollowCamera,
        add_camera_impulse,
    };
    use engine_model::{EntityDef, Scene};
    const TARGET: &str = "23000000-0000-4000-8000-000000000001";
    const CAMERA: &str = "23000000-0000-4000-8000-000000000002";
    fn target(x: f32) -> EntityDef {
        EntityDef {
            label: "Target".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                serde_json::json!(Transform {
                    translation: [x, 0., 0.],
                    ..Transform::default()
                }),
            )]),
        }
    }
    let scene = Scene {
        schema_version: 1,
        id: "23000000-0000-4000-8000-000000000003".into(),
        label: "Impulse continuity".into(),
        entities: BTreeMap::from([
            (TARGET.into(), target(0.)),
            (
                CAMERA.into(),
                EntityDef {
                    label: "Camera".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.follow_camera@1".into(),
                        serde_json::json!(FollowCamera {
                            target: TARGET.into(),
                            follow_factor: 1.,
                            ..FollowCamera::default()
                        }),
                    )]),
                },
            ),
        ]),
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(CameraCompositionPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("replace_camera_target").before("features.follow_camera"),
            |world, _| {
                if world.tick() == 1 {
                    world.despawn(TARGET)?;
                    world.spawn(TARGET, target(40.))?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(scene, 1).unwrap();
    let owner = engine.world().entity_lifetime(CAMERA).unwrap();
    engine = engine
        .edited_candidate(|world| {
            add_camera_impulse(
                world,
                CameraImpulseRequest {
                    owner,
                    translation: [1., 0., 0.],
                    yaw: 0.,
                    pitch: 0.,
                    duration_ticks: 10,
                    wave: engine_features::CameraImpulseWave::Decay,
                },
            )?;
            Ok(())
        })
        .unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    let previous = PoseFrame::capture(&engine, None);
    assert!(!previous.camera_override);
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    let current = PoseFrame::capture(&engine, previous.sprite_batches.as_ref());
    assert!(!current.camera_override);
    assert!(!previous.camera_continuous(&current));
    let exact = follow_camera_view(engine.world()).unwrap();
    assert_eq!(history.camera(&engine, 0.5).unwrap(), exact);
}

#[test]
fn camera_yaw_crosses_wrap_on_short_arc() {
    let a = std::f32::consts::PI - 0.1;
    let b = -std::f32::consts::PI + 0.1;
    assert!((shortest_angle(b - a) - 0.2).abs() < 0.000001);
}
#[test]
fn skin_hierarchy_replay_restore_and_teleport_share_one_pose() {
    use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor};
    use engine_model::{EntityDef, Scene};
    const ROOT: &str = "11000000-0000-4000-8000-000000000001";
    const MESH: &str = "11000000-0000-4000-8000-000000000002";
    const JOINT: &str = "11000000-0000-4000-8000-000000000003";
    fn move_pose(world: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
        world.get_mut::<Transform>(ROOT).unwrap().translation[0] += 2.;
        world.get_mut::<Transform>(JOINT).unwrap().rotation =
            Quat::from_rotation_z((world.tick() + 1) as f32 * 0.4).to_array();
        if world.tick() == 1 {
            world.get_mut::<Transform>(ROOT).unwrap().translation[0] += 100.;
            world.mark_presentation_discontinuity();
        }
        Ok(())
    }
    let entity = |label: &str, parent: Option<&str>, transform: Transform| EntityDef {
        label: label.into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            serde_json::to_value(transform).unwrap(),
        )]),
    };
    let mut mesh = entity("mesh", Some(ROOT), Transform::default());
    mesh.components.insert(
        "engine.mesh@1".into(),
        serde_json::json!({"asset":"0".repeat(64),"node_index":0}),
    );
    mesh.components.insert(
        "engine.skin@1".into(),
        serde_json::json!({"skin_index":0,"joints":[JOINT]}),
    );
    let scene = Scene {
        schema_version: 1,
        id: "11000000-0000-4000-8000-000000000004".into(),
        label: "Interpolated skin".into(),
        entities: BTreeMap::from([
            (
                ROOT.into(),
                entity(
                    "root",
                    None,
                    Transform {
                        scale: [2., 1., 1.],
                        ..Transform::default()
                    },
                ),
            ),
            (MESH.into(), mesh),
            (
                JOINT.into(),
                entity("joint", Some(ROOT), Transform::default()),
            ),
        ]),
    };
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("move_pose"), move_pose)
        .unwrap();
    let mut engine = builder.clone().build(scene.clone(), 1).unwrap();
    let mut exact = builder.build(scene, 1).unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);
    engine.step(InputState::default()).unwrap();
    exact.step(InputState::default()).unwrap();
    history.observe(&engine);
    let before = serde_json::to_value(engine.snapshot().unwrap()).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let halfway = history.entities(&engine, 0.5).unwrap();
    let mesh = halfway.iter().find(|entity| entity.id == MESH).unwrap();
    let joint = halfway.iter().find(|entity| entity.id == JOINT).unwrap();
    assert_eq!(mesh.translation[0], 1.);
    assert_eq!(
        mesh.skin.as_ref().unwrap().joint_world_matrices[0],
        joint.world_matrix.unwrap()
    );
    for alpha in [0., 0.25, 0.5, 1.] {
        history.entities(&engine, alpha).unwrap();
        history.camera(&engine, alpha).unwrap();
    }
    assert_eq!(
        before,
        serde_json::to_value(engine.snapshot().unwrap()).unwrap()
    );
    assert_eq!(
        before,
        serde_json::to_value(exact.snapshot().unwrap()).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&checkpoint).unwrap(),
        serde_json::to_value(engine.checkpoint().unwrap()).unwrap()
    );
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    assert!(
        history.previous.is_none(),
        "Explicit game teleport snaps the entire rig"
    );
    assert_eq!(
        history.entities(&engine, 0.).unwrap(),
        engine.presentation()
    );
    engine.restore(checkpoint).unwrap();
    assert_eq!(
        history.entities(&engine, 0.5).unwrap(),
        engine.presentation(),
        "Restore epoch rejects stale history even before a host reset"
    );
}
#[test]
fn same_uuid_replacement_snaps_instead_of_blending_removed_entity() {
    use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
    use engine_model::{EntityDef, Scene};
    const ACTOR: &str = "22000000-0000-4000-8000-000000000001";
    fn entity(x: f32) -> EntityDef {
        EntityDef {
            label: "Actor".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                serde_json::to_value(Transform {
                    translation: [x, 0., 0.],
                    ..Transform::default()
                })
                .unwrap(),
            )]),
        }
    }
    fn replace(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
        if world.tick() == 0 {
            world.get_mut::<Transform>(ACTOR).unwrap().translation[0] = 2.;
        } else {
            world.despawn(ACTOR)?;
            world.spawn(ACTOR, entity(40.))?;
        }
        Ok(())
    }
    let scene = Scene {
        schema_version: 1,
        id: "22000000-0000-4000-8000-000000000002".into(),
        label: "Replacement discontinuity".into(),
        entities: BTreeMap::from([(ACTOR.into(), entity(0.))]),
    };
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("replace_actor"), replace)
        .unwrap();
    let mut engine = builder.build(scene, 1).unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    assert_eq!(
        history.entities(&engine, 0.5).unwrap()[0].translation[0],
        1.
    );
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    assert!(
        history.previous.is_some(),
        "Lifetime checks snap the affected entity without discarding the frame"
    );
    let before = serde_json::to_value(engine.snapshot().unwrap()).unwrap();
    for alpha in [0., 0.5, 1.] {
        assert_eq!(
            history.entities(&engine, alpha).unwrap(),
            engine.presentation()
        );
    }
    assert_eq!(
        before,
        serde_json::to_value(engine.snapshot().unwrap()).unwrap()
    );
}

#[test]
fn weighted_sprite_palette_uses_interpolated_bones_and_snaps_rebinding() {
    use engine_core::{
        EngineBuilder, InputState, SPRITE_SKIN2D, Sprite, SpriteVertex2d, SystemDescriptor,
        prepare_sprite_skin2d,
    };
    use engine_model::{EntityDef, Scene};
    let owner = "77000000-0000-4000-8000-000000000001";
    let bone = "77000000-0000-4000-8000-000000000002";
    let entity = || EntityDef {
        label: "Planar interpolation".into(),
        parent: None,
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            serde_json::json!(Transform::default()),
        )]),
    };
    let mut s = Scene {
        schema_version: 1,
        id: "77000000-0000-4000-8000-000000000000".into(),
        label: "Planar".into(),
        entities: BTreeMap::from([(owner.into(), entity()), (bone.into(), entity())]),
    };
    s.entities.get_mut(owner).unwrap().components.insert(
        "engine.sprite@1".into(),
        serde_json::json!(Sprite {
            texture: "a".repeat(64),
            ..Default::default()
        }),
    );
    let v = |p| SpriteVertex2d {
        position: p,
        uv: [0.5; 2],
        joints: [0; 4],
        weights: [1., 0., 0., 0.],
    };
    let skin = prepare_sprite_skin2d(
        &s,
        owner,
        vec![bone.into()],
        vec![v([0., 0.]), v([1., 0.]), v([0., 1.])],
        vec![[0, 1, 2]],
    )
    .unwrap();
    s.entities
        .get_mut(owner)
        .unwrap()
        .components
        .insert(SPRITE_SKIN2D.into(), serde_json::json!(skin));
    let mut b = EngineBuilder::new();
    b.add_system(SystemDescriptor::new("rotate"), move |w, _| {
        w.get_mut::<Transform>("77000000-0000-4000-8000-000000000002")
            .unwrap()
            .rotation = Quat::from_rotation_z(1.).to_array();
        Ok(())
    })
    .unwrap();
    let mut e = b.build(s, 1).unwrap();
    let mut h = PresentationHistory::default();
    h.set_enabled(true, &e);
    e.step(InputState::default()).unwrap();
    h.observe(&e);
    let before = e.checkpoint().unwrap();
    let p = h.entities(&e, 0.5).unwrap();
    let sprite = p.iter().find(|p| p.id == owner).unwrap();
    let bone = p.iter().find(|p| p.id == bone).unwrap();
    assert_eq!(
        sprite.sprite_skin.as_ref().unwrap().bone_world[0],
        engine_core::sprite_planar_matrix(Mat4::from_cols_array_2d(&bone.world_matrix.unwrap()))
            .unwrap()
            .to_cols_array_2d()
    );
    let vertices =
        engine_core::deform_sprite_skin(sprite.sprite_skin.as_ref().unwrap(), Mat4::IDENTITY)
            .unwrap();
    let expected = (Quat::from_rotation_z(0.5) * Vec3::X).truncate();
    assert!((glam::Vec2::from_array(vertices[1]) - expected).length() < 1e-6);
    assert_eq!(e.checkpoint().unwrap(), before);
    let mut changed = h.current.as_ref().unwrap().clone();
    changed.tick += 1;
    changed.sprite_skins.get_mut(owner).unwrap().vertices[0].uv = [0.; 2];
    assert!(
        h.current
            .as_ref()
            .unwrap()
            .blocked_rig_poses(&changed)
            .contains(owner)
    );
}
#[test]
fn lifecycle_changes_snap_only_affected_pose_chains_and_global_resets_snap_all() {
    use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
    use engine_model::{EntityDef, Scene};
    const A: &str = "33000000-0000-4000-8000-000000000001";
    const B: &str = "33000000-0000-4000-8000-000000000002";
    const CHILD: &str = "33000000-0000-4000-8000-000000000003";
    const TEMP: &str = "33000000-0000-4000-8000-000000000004";
    fn entity(x: f32, parent: Option<&str>) -> EntityDef {
        EntityDef {
            label: "Pose".into(),
            parent: parent.map(str::to_owned),
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                serde_json::to_value(Transform {
                    translation: [x, 0., 0.],
                    ..Default::default()
                })
                .unwrap(),
            )]),
        }
    }
    fn edit(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
        world.get_mut::<Transform>(A).unwrap().translation[0] += 2.;
        world.get_mut::<Transform>(B).unwrap().translation[0] += 2.;
        match world.tick() {
            0 => world.spawn(TEMP, entity(0., None))?,
            1 => {
                world.despawn(TEMP)?;
            }
            2 => {
                world.set_parent(A, Some(B))?;
                world.set_parent(A, None)?;
            }
            3 => {
                let pose = world.get::<Transform>(A).unwrap().clone();
                world.remove_component::<Transform>(A)?;
                world.insert(A, pose)?;
            }
            4 => {
                world.despawn(A)?;
                world.spawn(A, entity(40., None))?;
            }
            5 => world.mark_presentation_discontinuity(),
            _ => {}
        }
        Ok(())
    }
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("lifecycle_motion"), edit)
        .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: "33000000-0000-4000-8000-000000000099".into(),
        label: "Selective presentation".into(),
        entities: BTreeMap::from([
            (A.into(), entity(0., None)),
            (B.into(), entity(100., None)),
            (CHILD.into(), entity(1., Some(A))),
        ]),
    };
    let mut engine = builder.build(scene, 1).unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);
    for tick in 0..6 {
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        let before = engine.checkpoint().unwrap();
        let sampled = history.entities(&engine, 0.5).unwrap();
        let x = |id: &str| sampled.iter().find(|e| e.id == id).unwrap().translation[0];
        let live_a = engine.world().get::<Transform>(A).unwrap().translation[0];
        let live_b = engine.world().get::<Transform>(B).unwrap().translation[0];
        assert_eq!(
            x(A),
            if tick < 2 { live_a - 1. } else { live_a },
            "actor tick{tick}"
        );
        assert_eq!(
            x(B),
            if tick == 5 { live_b } else { live_b - 1. },
            "unrelated tick{tick}"
        );
        if tick < 4 {
            assert_eq!(x(CHILD), x(A) + 1.);
        }
        assert!(history.entities(&engine, f32::NAN).is_err());
        assert!(matches!(
            history.entities_cow(&engine, 1.0).unwrap(),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(
            history.entities_cow(&engine, 0.5).unwrap().as_ref(),
            sampled.as_slice()
        );
        assert_eq!(engine.checkpoint().unwrap(), before);
    }
}
#[test]
fn remote_partial_lifetimes_and_local_resets_never_blend_stale_poses() {
    let mut a = frame(
        1,
        &[
            ("remote", None, Transform::default()),
            ("local", None, Transform::default()),
        ],
    );
    a.owners.insert("remote".into(), "bob".into());
    let mut b = a.clone();
    b.tick = 2;
    b.poses.get_mut("remote").unwrap().transform.translation[0] = 2.;
    let mut network = NetworkPresentation {
        frames: VecDeque::from([a.clone(), b.clone()]),
        peer: "alice".into(),
        epoch: 0,
        cursor: 1.5,
        local_reset_epoch: 0,
    };
    let mut live = b.clone();
    network.sample(&mut live);
    assert_eq!(live.poses["remote"].transform.translation[0], 1.);
    live = b.clone();
    live.reset_epoch = 1;
    network.sample(&mut live);
    assert_eq!(live.poses["remote"].transform.translation[0], 2.);
    live = b.clone();
    live.poses.get_mut("remote").unwrap().generation = 9;
    network.sample(&mut live);
    assert_eq!(live.poses["remote"].transform.translation[0], 2.);
    live = b.clone();
    live.joints.insert("remote".into(), vec!["local".into()]);
    network.sample(&mut live);
    assert_eq!(
        live.poses["remote"].transform.translation[0], 2.,
        "Live skin rebinding cannot reuse an older remote palette"
    );
    b.tick = 3;
    b.poses.remove("remote");
    b.owners.remove("remote");
    network.push(b.clone(), 0);
    live = b;
    network.sample(&mut live);
    assert_eq!(live.poses["local"].transform.translation[0], 0.);
    a.tick = 4;
    a.reset_epoch = 2;
    network.push(a, 1);
    assert_eq!(network.frames.len(), 1);
}

#[test]
fn sprite_batches_history_interpolates_two_ticks_over_entity_cap_and_snaps_on_reset() {
    use engine_core::{
        EngineBuilder, EngineWorld, InputState, SpriteBatch2d, SpriteBlend, SpriteInstance2d,
        SystemDescriptor, TickContext,
    };
    use engine_model::Scene;

    fn move_batches(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        let tick = (ctx.tick + 1) as f32;
        let batches = world.sprite_batches_mut().expect("sprite batches enabled");
        batches.batches.clear();
        let mut instances = Vec::with_capacity(5000);
        for i in 0..5000u32 {
            instances.push(SpriteInstance2d {
                id: i + 1,
                position: [i as f32 + tick * 2.0, tick * 4.0, 0.0],
                rotation: if tick <= 1.0 { 3.0 } else { -3.0 },
                tint: [2.0, 1.0, 0.5, 1.0],
                ..Default::default()
            });
        }
        batches.batches.push(SpriteBatch2d {
            texture: "b".repeat(64),
            filter: "linear".into(),
            layer: 1,
            blend: SpriteBlend::Additive,
            instances,
        });
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder.enable_sprite_batches().unwrap();
    builder
        .add_system(SystemDescriptor::new("move_batches"), move_batches)
        .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: "33000000-0000-4000-8000-000000000098".into(),
        label: "Sprite batch presentation".into(),
        entities: BTreeMap::new(),
    };
    let mut engine = builder.build(scene, 1).unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);

    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);

    let mid = history
        .sprite_batches(&engine, 0.5)
        .unwrap()
        .expect("batches present");
    assert_eq!(mid.batches.len(), 1);
    assert_eq!(mid.batches[0].instances.len(), 5000);
    let first = &mid.batches[0].instances[0];
    // Tick 1: x = 2.0, y = 4.0; Tick 2: x = 4.0, y = 8.0 -> midpoint (3.0, 6.0)
    assert!((first.position[0] - 3.0).abs() < 1e-4);
    assert!((first.position[1] - 6.0).abs() < 1e-4);
    assert!((first.rotation - std::f32::consts::PI).abs() < 1e-4);

    // Snap clears previous bracket so alpha 0.25 returns current tick pose without blending.
    history.snap(&engine);
    let snapped = history
        .sprite_batches(&engine, 0.25)
        .unwrap()
        .expect("batches present");
    assert!((snapped.batches[0].instances[0].position[0] - 4.0).abs() < 1e-4);

    // Checkpoint/restore roundtrip preserves the registered resource cleanly.
    let checkpoint = engine.checkpoint().unwrap();
    engine.restore(checkpoint).unwrap();
    assert_eq!(engine.sprite_batches().unwrap().total_instances(), 5000);
}

#[test]
fn sprite_batches_shared_pooled_reuses_arc_allocation_across_alphas() {
    use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
    use engine_model::{Scene, SpriteBatch2d, SpriteBlend, SpriteInstance2d};

    fn advance(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        let tick = (ctx.tick + 1) as f32;
        let batches = world.sprite_batches_mut().expect("batches enabled");
        batches.batches.clear();
        batches.batches.push(SpriteBatch2d {
            texture: "d".repeat(64),
            filter: "linear".into(),
            layer: 0,
            blend: SpriteBlend::Alpha,
            instances: (1..=64u32)
                .map(|id| SpriteInstance2d {
                    id,
                    position: [id as f32 + tick * 2.0, 0.0, 0.0],
                    ..Default::default()
                })
                .collect(),
        });
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder.enable_sprite_batches().unwrap();
    builder
        .add_system(SystemDescriptor::new("advance"), advance)
        .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: "33000000-0000-4000-8000-00000000009a".into(),
        label: "Pooled Arc reuse".into(),
        entities: BTreeMap::new(),
    };
    let mut engine = builder.build(scene, 1).unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);

    let first = history
        .sprite_batches_shared_pooled(&engine, 0.25)
        .unwrap()
        .expect("interpolated batches");
    let first_ptr = first.batches[0].instances.as_ptr();
    assert!((first.batches[0].instances[0].position[0] - 3.5).abs() < 1e-4);
    drop(first);

    let second = history
        .sprite_batches_shared_pooled(&engine, 0.75)
        .unwrap()
        .expect("interpolated batches");
    assert_eq!(second.batches[0].instances.as_ptr(), first_ptr);
    assert!((second.batches[0].instances[0].position[0] - 4.5).abs() < 1e-4);
}

#[test]
fn sprite_batches_shared_reuses_arc_on_unchanged_and_alpha_one() {
    use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
    use engine_model::{Scene, SpriteBatch2d, SpriteBlend, SpriteInstance2d};
    use std::sync::Arc;

    fn seed_once(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        if ctx.tick == 0 {
            let batches = world.sprite_batches_mut().expect("sprite batches enabled");
            batches.batches.push(SpriteBatch2d {
                texture: "c".repeat(64),
                filter: "linear".into(),
                layer: 0,
                blend: SpriteBlend::Alpha,
                instances: vec![SpriteInstance2d {
                    id: 1,
                    position: [1.0, 2.0, 0.0],
                    ..Default::default()
                }],
            });
        }
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder.enable_sprite_batches().unwrap();
    builder
        .add_system(SystemDescriptor::new("seed_once"), seed_once)
        .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: "33000000-0000-4000-8000-000000000099".into(),
        label: "Shared sprite batch Arc reuse".into(),
        entities: BTreeMap::new(),
    };
    let mut engine = builder.build(scene, 1).unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);

    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    let first = history
        .sprite_batches_shared(&engine, 1.0)
        .unwrap()
        .expect("batches present");
    let again = history
        .sprite_batches_shared(&engine, 1.0)
        .unwrap()
        .expect("batches present");
    assert!(Arc::ptr_eq(&first, &again));

    // Next tick leaves sprite_batches untouched: PoseFrame::capture reuses the Arc,
    // and even mid-frame alpha 0.5 returns the same Arc without cloning or interpolating.
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    let unchanged_mid = history
        .sprite_batches_shared(&engine, 0.5)
        .unwrap()
        .expect("batches present");
    assert!(Arc::ptr_eq(&first, &unchanged_mid));

    let cached = history
        .sprite_batches_cached(&engine, 0.5)
        .unwrap()
        .expect("cached batches present");
    assert_eq!(cached, first.as_ref());
}

#[test]
fn observe_reuses_pose_frame_vec_allocation_in_steady_state() {
    use engine_core::{EngineBuilder, InputState};
    use engine_model::{EntityDef, Scene};

    let mut entities = BTreeMap::new();
    for i in 0..32u32 {
        let id = format!("44000000-0000-4000-8000-{i:012}");
        entities.insert(
            id,
            EntityDef {
                label: format!("e{i}"),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::to_value(Transform::default()).unwrap(),
                )]),
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "44000000-0000-4000-8000-0000000000ff".into(),
        label: "PoseFrame steady-state reuse".into(),
        entities,
    };
    let mut engine = EngineBuilder::new().build(scene, 1).unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);

    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    let ptr_a = history.previous.as_ref().unwrap().poses.as_ptr();
    let ptr_b = history.current.as_ref().unwrap().poses.as_ptr();
    let cap_a = history.previous.as_ref().unwrap().poses.capacity();
    let cap_b = history.current.as_ref().unwrap().poses.capacity();
    assert_ne!(ptr_a, ptr_b);
    assert!(cap_a >= 32 && cap_b >= 32);

    // Next tick recycles `previous` (ptr_a) into `current` and shifts `ptr_b` into `previous`.
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    assert_eq!(history.previous.as_ref().unwrap().poses.as_ptr(), ptr_b);
    assert_eq!(history.current.as_ref().unwrap().poses.as_ptr(), ptr_a);

    // Following tick ping-pongs back to the exact same two Vec buffers with zero reallocs.
    engine.step(InputState::default()).unwrap();
    history.observe(&engine);
    assert_eq!(history.previous.as_ref().unwrap().poses.as_ptr(), ptr_a);
    assert_eq!(history.current.as_ref().unwrap().poses.as_ptr(), ptr_b);
}

#[test]
fn local_rider_on_remotely_owned_moving_rotating_platform_has_zero_slip_across_alphas() {
    let foot_offset = [0.0, -0.5, 0.0];
    let local_foot = Vec3::new(3.5, 0.5, -1.25);
    let local_yaw = 0.35f32;
    let make_tick = |tick: u64| {
        let t = tick as f32;
        let plat_pos = Vec3::new(t * 1.2, 0.2 * t, -t * 0.5);
        let plat_rot = Quat::from_rotation_y(t * 0.22);
        let rider_pos = plat_pos + plat_rot * local_foot - Vec3::from_array(foot_offset);
        let rider_rot = plat_rot * Quat::from_rotation_y(local_yaw);
        let mut f = frame(
            tick,
            &[
                (
                    "platform",
                    None,
                    Transform {
                        translation: plat_pos.to_array(),
                        rotation: plat_rot.to_array(),
                        scale: [12.0, 1.0, 12.0],
                    },
                ),
                (
                    "local_rider",
                    None,
                    Transform {
                        translation: rider_pos.to_array(),
                        rotation: rider_rot.to_array(),
                        scale: [0.8, 1.8, 0.8],
                    },
                ),
            ],
        );
        f.owners = BTreeMap::from([
            ("platform".into(), "bob".into()),
            ("local_rider".into(), "alice".into()),
        ]);
        f.platforms.insert("platform".into());
        f.rides.insert(
            "local_rider".into(),
            RideBinding {
                platform: "platform".into(),
                foot_offset,
                upright: true,
            },
        );
        f
    };

    // Network buffer lags 3+ ticks behind the local predicted bracket (ticks 5..6).
    let network = NetworkPresentation {
        frames: VecDeque::from([make_tick(1), make_tick(2), make_tick(3)]),
        peer: "alice".into(),
        epoch: 0,
        cursor: 2.4,
        local_reset_epoch: 0,
    };
    let prev = make_tick(5);
    let curr = make_tick(6);
    let mask = prev.sampling_mask_vec(&curr);

    for alpha in [0.0f32, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0] {
        let mut sampled = curr.clone();
        if alpha < 1.0 {
            for (idx, (id, pose)) in sampled.poses.0.iter_mut().enumerate() {
                if mask[idx] == 2
                    && let (Some(a), Some(b)) = (
                        prev.poses.get_hinted(id, idx),
                        curr.poses.get_hinted(id, idx),
                    )
                {
                    pose.transform = local_transform(&a.transform, &b.transform, alpha);
                }
            }
            apply_local_platform_rides(&prev, &curr, &mut sampled, &mask, alpha);
        }
        network.sample(&mut sampled);

        // Platform must stay on the shared predicted timeline (around x = 6.0..7.2),
        // NOT pulled back to network cursor 2.4 (around x = 2.88).
        let expected_plat_x = lerp(5.0 * 1.2, 6.0 * 1.2, alpha);
        let plat = &sampled.poses["platform"].transform;
        let rider = &sampled.poses["local_rider"].transform;
        assert!(
            (plat.translation[0] - expected_plat_x).abs() < 1e-4,
            "alpha={alpha}: platform was delayed to x={} instead of predicted {expected_plat_x}",
            plat.translation[0]
        );

        let p_pos = Vec3::from_array(plat.translation);
        let p_rot = Quat::from_array(plat.rotation).normalize();
        let r_pos = Vec3::from_array(rider.translation);
        let r_rot = Quat::from_array(rider.rotation).normalize();
        let measured_foot = p_rot.conjugate() * (r_pos + Vec3::from_array(foot_offset) - p_pos);
        assert!(
            (measured_foot - local_foot).length() < 1e-4,
            "alpha={alpha}: local rider slipped on remote platform: got {measured_foot:?}, expected {local_foot:?}"
        );
        let rel_rot = (p_rot.conjugate() * r_rot).normalize();
        let expected_rel = Quat::from_rotation_y(local_yaw);
        assert!(
            rel_rot.dot(expected_rel).abs() > 0.999_99,
            "alpha={alpha}: local rider yaw drifted relative to platform"
        );
    }
}

#[test]
fn remote_rider_on_local_remote_and_unowned_tilting_platforms_has_zero_slip() {
    let foot_offset = [0.0, -0.5, 0.0];
    let stand_foot = Vec3::new(-2.0, 0.5, 1.75);
    let stand_yaw = -0.4f32;

    for platform_owner in [Some("alice"), Some("bob"), None] {
        let make_tick = |tick: u64, far_offset: f32| {
            let t = tick as f32;
            let plat_pos = Vec3::new(far_offset + t * 1.5, 0.1 * t, t * 0.8);
            // Combined yaw + pitch + roll tilt.
            let plat_rot = Quat::from_rotation_y(t * 0.2)
                * Quat::from_rotation_x(0.08 * t)
                * Quat::from_rotation_z(-0.05 * t);
            let plat_heading = heading_quat(plat_rot);

            let stand_pos = plat_pos + plat_rot * stand_foot - Vec3::from_array(foot_offset);
            let stand_rot = plat_heading * Quat::from_rotation_y(stand_yaw);

            // Second remote rider walks linearly along +X in platform-local space.
            let walk_foot = Vec3::new(0.5 * t, 0.5, -1.0);
            let walk_pos = plat_pos + plat_rot * walk_foot - Vec3::from_array(foot_offset);
            let walk_rot = plat_heading * Quat::from_rotation_y(0.1 * t);

            let mut f = frame(
                tick,
                &[
                    (
                        "local_observer",
                        None,
                        Transform {
                            translation: [0.0, 0.0, 0.0],
                            ..Default::default()
                        },
                    ),
                    (
                        "platform",
                        None,
                        Transform {
                            translation: plat_pos.to_array(),
                            rotation: plat_rot.to_array(),
                            scale: [14.0, 1.0, 14.0],
                        },
                    ),
                    (
                        "remote_stand",
                        None,
                        Transform {
                            translation: stand_pos.to_array(),
                            rotation: stand_rot.to_array(),
                            scale: [0.8, 1.8, 0.8],
                        },
                    ),
                    (
                        "remote_walk",
                        None,
                        Transform {
                            translation: walk_pos.to_array(),
                            rotation: walk_rot.to_array(),
                            scale: [0.8, 1.8, 0.8],
                        },
                    ),
                ],
            );
            f.owners.insert("local_observer".into(), "alice".into());
            if let Some(owner) = platform_owner {
                f.owners.insert("platform".into(), owner.into());
            }
            f.owners.insert("remote_stand".into(), "charlie".into());
            f.owners.insert("remote_walk".into(), "dave".into());
            f.platforms.insert("platform".into());
            let binding = RideBinding {
                platform: "platform".into(),
                foot_offset,
                upright: true,
            };
            f.rides.insert("remote_stand".into(), binding.clone());
            f.rides.insert("remote_walk".into(), binding);
            f
        };

        // Test both nearby (shared predicted time) and distant (delayed remote platform).
        for (far_offset, expect_delayed_platform) in
            [(0.0f32, false), (250.0f32, platform_owner == Some("bob"))]
        {
            let network = NetworkPresentation {
                frames: VecDeque::from([make_tick(1, far_offset), make_tick(2, far_offset)]),
                peer: "alice".into(),
                epoch: 0,
                cursor: 1.5,
                local_reset_epoch: 0,
            };
            let mut live = make_tick(5, far_offset);
            let live_plat_x = live.poses["platform"].transform.translation[0];
            network.sample(&mut live);

            let plat = &live.poses["platform"].transform;
            if expect_delayed_platform {
                let expected_x = far_offset + 1.5 * 1.5;
                assert!(
                    (plat.translation[0] - expected_x).abs() < 1e-4,
                    "distant remote platform should use delayed network buffer"
                );
            } else {
                assert!(
                    (plat.translation[0] - live_plat_x).abs() < 1e-4,
                    "owner={platform_owner:?} nearby platform must stay on predicted time"
                );
            }

            let p_pos = Vec3::from_array(plat.translation);
            let p_rot = Quat::from_array(plat.rotation).normalize();

            // Standing remote rider has zero platform-local foot slip and stays upright.
            let stand = &live.poses["remote_stand"].transform;
            let s_pos = Vec3::from_array(stand.translation);
            let s_rot = Quat::from_array(stand.rotation).normalize();
            let measured_stand =
                p_rot.conjugate() * (s_pos + Vec3::from_array(foot_offset) - p_pos);
            assert!(
                (measured_stand - stand_foot).length() < 1e-4,
                "owner={platform_owner:?} far={far_offset}: remote standing rider slipped: {measured_stand:?} vs {stand_foot:?}"
            );
            assert!(
                (s_rot * Vec3::Y).y > 0.9999,
                "upright remote character must not tilt sideways on pitching/rolling deck"
            );

            // Walking remote rider interpolates its deck-local foot to midpoint (0.75, 0.5, -1.0)
            // composed onto the platform's drawn pose.
            let walk = &live.poses["remote_walk"].transform;
            let w_pos = Vec3::from_array(walk.translation);
            let measured_walk = p_rot.conjugate() * (w_pos + Vec3::from_array(foot_offset) - p_pos);
            let expected_walk = Vec3::new(0.75, 0.5, -1.0);
            assert!(
                (measured_walk - expected_walk).length() < 1e-4,
                "owner={platform_owner:?} far={far_offset}: remote walking rider drifted: {measured_walk:?} vs {expected_walk:?}"
            );
        }
    }
}

#[test]
fn mount_dismount_and_absent_platform_fallback_to_world_space_without_nan_or_pop() {
    let make = |tick: u64, rider_x: f32, riding: Option<&str>| {
        let mut f = frame(
            tick,
            &[
                (
                    "platform",
                    None,
                    Transform {
                        translation: [tick as f32 * 2.0, 0.0, 0.0],
                        rotation: Quat::from_rotation_y(tick as f32 * 0.25).to_array(),
                        scale: [10.0, 1.0, 10.0],
                    },
                ),
                (
                    "rider",
                    None,
                    Transform {
                        translation: [rider_x, 1.0, 0.0],
                        ..Default::default()
                    },
                ),
            ],
        );
        f.owners.insert("platform".into(), "bob".into());
        f.owners.insert("rider".into(), "charlie".into());
        f.platforms.insert("platform".into());
        if let Some(pid) = riding {
            f.rides.insert(
                "rider".into(),
                RideBinding {
                    platform: pid.into(),
                    foot_offset: [0.0, -0.5, 0.0],
                    upright: true,
                },
            );
        }
        f
    };

    // 1. Mount transition: None -> Some("platform") falls back cleanly to world-space midpoint.
    let mount_net = NetworkPresentation {
        frames: VecDeque::from([make(1, 1.0, None), make(2, 3.0, Some("platform"))]),
        peer: "alice".into(),
        epoch: 0,
        cursor: 1.5,
        local_reset_epoch: 0,
    };
    let mut live_mount = make(3, 5.0, Some("platform"));
    mount_net.sample(&mut live_mount);
    let mount_t = &live_mount.poses["rider"].transform;
    assert!(mount_t.translation.iter().all(|v| v.is_finite()));
    assert!(mount_t.rotation.iter().all(|v| v.is_finite()));
    assert!((mount_t.translation[0] - 2.0).abs() < 1e-5);

    // 2. Dismount transition: Some("platform") -> None falls back cleanly to world-space midpoint.
    let dismount_net = NetworkPresentation {
        frames: VecDeque::from([make(2, 3.0, Some("platform")), make(3, 5.0, None)]),
        peer: "alice".into(),
        epoch: 0,
        cursor: 2.5,
        local_reset_epoch: 0,
    };
    let mut live_dismount = make(4, 7.0, None);
    dismount_net.sample(&mut live_dismount);
    let dismount_t = &live_dismount.poses["rider"].transform;
    assert!(dismount_t.translation.iter().all(|v| v.is_finite()));
    assert!(dismount_t.rotation.iter().all(|v| v.is_finite()));
    assert!((dismount_t.translation[0] - 4.0).abs() < 1e-5);

    // 3. Discontinuous/absent platform in live frame falls back cleanly to world-space midpoint.
    let absent_net = NetworkPresentation {
        frames: VecDeque::from([
            make(1, 2.0, Some("platform")),
            make(2, 4.0, Some("platform")),
        ]),
        peer: "alice".into(),
        epoch: 0,
        cursor: 1.5,
        local_reset_epoch: 0,
    };
    let mut live_absent = make(3, 6.0, Some("platform"));
    live_absent.poses.remove("platform");
    absent_net.sample(&mut live_absent);
    let absent_t = &live_absent.poses["rider"].transform;
    assert!(absent_t.translation.iter().all(|v| v.is_finite()));
    assert!((absent_t.translation[0] - 3.0).abs() < 1e-5);
}
