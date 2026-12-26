use super::*;
use engine_core::InputState;
use engine_model::{EntityDef, Scene};
const FLOOR: &str = "10000000-0000-4000-8000-000000000001";
const BALL: &str = "10000000-0000-4000-8000-000000000002";
fn scene() -> Scene {
    let entity = |label: &str, position, scale, kind: &str, shape: &str| EntityDef {
        label: label.into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    scale,
                    ..Default::default()
                }),
            ),
            (
                "engine.shape@1".into(),
                json!({"kind":shape,"color":[0.5,0.7,0.9]}),
            ),
            (
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: kind.into(),
                    ..Default::default()
                }),
            ),
            (
                COLLIDER.into(),
                json!(Collider {
                    shape: shape.into(),
                    sensor: false
                }),
            ),
        ]),
    };
    Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000000".into(),
        label: "Physics test".into(),
        entities: BTreeMap::from([
            (
                FLOOR.into(),
                entity("Floor", [0., -0.5, 0.], [20., 1., 20.], "fixed", "box"),
            ),
            (
                BALL.into(),
                entity("Ball", [0., 5., 0.], [1., 1., 1.], "dynamic", "sphere"),
            ),
        ]),
    }
}
fn engine() -> engine_core::Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder.build(scene(), 17).unwrap()
}
#[test]
fn parented_prefab_bodies_use_world_physics_and_restore_local_state() {
    let mut scene = scene();
    let anchor = "10000000-0000-4000-8000-000000000003";
    scene.entities.insert(
        anchor.into(),
        EntityDef {
            label: "Prefab anchor".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [3., 2., -1.],
                    rotation: glam::Quat::from_rotation_y(0.4).to_array(),
                    scale: [1.5; 3]
                }),
            )]),
        },
    );
    scene.entities.get_mut(BALL).unwrap().parent = Some(anchor.into());
    let make = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.build(scene.clone(), 17).unwrap()
    };
    let mut run = make();
    run.advance(240, InputState::default()).unwrap();
    let pose = run.world().world_transform(BALL).unwrap();
    assert!((pose.translation[1] - 0.75).abs() < 0.04);
    assert!((pose.translation[0] - 3.).abs() < 0.01);
    assert!(run.world().get::<Transform>(BALL).unwrap().translation[1] < 0.);
    let cp = run.checkpoint().unwrap();
    let mut restored = make();
    restored
        .restore(serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap())
        .unwrap();
    run.advance(90, InputState::default()).unwrap();
    restored.advance(90, InputState::default()).unwrap();
    assert_eq!(
        run.snapshot().unwrap().state_hash,
        restored.snapshot().unwrap().state_hash
    );
}
#[test]
fn nonuniform_physical_parent_and_nested_physics_are_rejected() {
    let mut scene = scene();
    let anchor = "10000000-0000-4000-8000-000000000003";
    scene.entities.insert(
        anchor.into(),
        EntityDef {
            label: "Anchor".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform {
                    scale: [1., 2., 1.],
                    ..Default::default()
                }),
            )]),
        },
    );
    scene.entities.get_mut(BALL).unwrap().parent = Some(anchor.into());
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    assert!(
        Scene::from_json_with_registry(
            &serde_json::to_string(&scene).unwrap(),
            builder.model_registry()
        )
        .unwrap_err()
        .iter()
        .any(|d| d.code == "physics_parent_transform")
    );
    assert!(builder.build(scene.clone(), 17).is_err());
    scene.entities.get_mut(BALL).unwrap().parent = Some(FLOOR.into());
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    assert!(builder.build(scene, 17).is_err());
}
#[test]
fn bodies_fall_collide_sleep_and_can_be_queried() {
    let mut run = engine();
    run.advance(240, InputState::default()).unwrap();
    let body = run.world().get::<Transform>(BALL).unwrap();
    assert!(
        (body.translation[1] - 0.5).abs() < 0.05,
        "{:?}",
        body.translation
    );
    assert!(
        run.world()
            .events()
            .iter()
            .any(|e| e.kind == "collision.started")
    );
    let hit = ray_cast(run.world(), [0., 10., 0.], [0., -1., 0.], 100.)
        .unwrap()
        .unwrap();
    assert_eq!(hit.entity_id, BALL);
}
#[test]
fn checkpoint_retains_contact_solver_and_future_motion() {
    let mut run = engine();
    run.advance(35, InputState::default()).unwrap();
    let cp = run.checkpoint().unwrap();
    let serialized = serde_json::to_string(&cp).unwrap();
    let mut restored = engine();
    restored
        .restore(serde_json::from_str(&serialized).unwrap())
        .unwrap();
    for _ in 0..160 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(
            run.world().get::<Transform>(BALL),
            restored.world().get::<Transform>(BALL)
        );
    }
    assert_eq!(
        run.snapshot().unwrap().state_hash,
        restored.snapshot().unwrap().state_hash
    );
}
#[test]
fn no_op_reconciliation_preserves_solver_bytes_and_continued_motion() {
    for phase in ["initial", "active", "contact", "sleeping"] {
        let mut run = engine();
        let mut reached = phase == "initial";
        for _ in 0..600 {
            if reached {
                break;
            }
            run.step(InputState::default()).unwrap();
            let physics = run.world().resource::<PhysicsState>().unwrap();
            let sleeping = physics.world.bodies[physics.links[BALL].body].is_sleeping();
            reached = match phase {
                "active" => !sleeping && physics.contacts.is_empty(),
                "contact" => !sleeping && !physics.contacts.is_empty(),
                "sleeping" => sleeping && !physics.contacts.is_empty(),
                _ => unreachable!(),
            };
        }
        assert!(reached, "Fixture never reached {phase} physics");
        let before = run.checkpoint().unwrap();
        let mut candidate = run.edited_candidate(|_| Ok(())).unwrap();
        assert_eq!(candidate.checkpoint().unwrap(), before, "{phase}");
        candidate = candidate.edited_candidate(|_| Ok(())).unwrap();
        assert_eq!(candidate.checkpoint().unwrap(), before, "Repeated {phase}");
        for _ in 0..60 {
            run.step(InputState::default()).unwrap();
            candidate.step(InputState::default()).unwrap();
            assert_eq!(
                candidate.checkpoint().unwrap(),
                run.checkpoint().unwrap(),
                "Continued {phase} at tick {}",
                run.tick()
            );
        }
    }
}
#[test]
fn sensor_events_do_not_block_falling_bodies() {
    let mut scene = scene();
    scene
        .entities
        .get_mut(FLOOR)
        .unwrap()
        .components
        .get_mut(COLLIDER)
        .unwrap()["sensor"] = json!(true);
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    let mut run = builder.build(scene, 17).unwrap();
    run.advance(120, InputState::default()).unwrap();
    assert!(run.world().get::<Transform>(BALL).unwrap().translation[1] < -2.);
    assert!(
        run.world()
            .events()
            .iter()
            .any(|e| e.kind == "sensor.entered")
    );
    assert!(
        run.world()
            .events()
            .iter()
            .any(|e| e.kind == "sensor.exited")
    );
}
fn resign(checkpoint: &mut engine_core::Checkpoint) {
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
}
#[test]
fn signed_but_inconsistent_backend_checkpoints_are_rejected_without_mutation() {
    let mutations: [fn(&mut PhysicsState); 6] = [
        |state| {
            let duplicate = state.links[BALL].clone();
            state.links.insert(FLOOR.into(), duplicate);
        },
        |state| {
            let handle = state.links[BALL].body;
            state.world.bodies[handle].set_translation(Vector::new(8., 9., 10.), true);
        },
        |state| {
            let handle = state.links[BALL].body;
            state.world.bodies[handle].set_linvel(Vector::new(1., 2., 3.), true);
        },
        |state| {
            let handle = state.links[BALL].body;
            state.world.bodies[handle].set_angvel(Vector::new(f32::NAN, 0., 0.), true);
        },
        |state| {
            let handle = state.links[BALL].collider;
            state.world.colliders[handle].set_translation_wrt_parent(Vector::new(2., 0., 0.));
        },
        |state| {
            let handle = state.links[BALL].collider;
            state.world.colliders[handle].set_translation(Vector::new(8., 9., 10.));
        },
    ];
    for mutate in mutations {
        let mut run = engine();
        run.advance(12, InputState::default()).unwrap();
        let before = run.snapshot().unwrap();
        let mut checkpoint = run.checkpoint().unwrap();
        let mut state: PhysicsState =
            serde_json::from_value(checkpoint.resources[PHYSICS_STATE].clone()).unwrap();
        mutate(&mut state);
        checkpoint
            .resources
            .insert(PHYSICS_STATE.into(), serde_json::to_value(state).unwrap());
        resign(&mut checkpoint);
        let error = run.restore(checkpoint).unwrap_err();
        assert!(error.contains("Physics checkpoint"), "{error}");
        assert_eq!(before, run.snapshot().unwrap());
    }
}
#[test]
fn dual_simulation_authority_is_rejected_in_authoring_and_runtime() {
    let mut scene = scene();
    scene.entities.get_mut(BALL).unwrap().components.insert(
        "engine.body@1".into(),
        json!({"kind":"dynamic","solid":true}),
    );
    // Authoring validates against the application's own builder registry. Since 1bd7b58
    // (arena compatibility is opt-in) the bare `Scene::validate()` default registry no
    // longer carries arena/legacy physics; that route is `engine_legacy::default_registry()`.
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    let authoring = scene.validate_with_registry(builder.model_registry());
    assert!(authoring.iter().any(|error| {
        error.code == "physics_authority_conflict"
            && error.path == format!("/entities/{BALL}/components")
    }));
    // Runtime admission refuses the same scene.
    let error = builder.build(scene, 0).err().unwrap();
    assert!(error.contains("physics_authority_conflict"), "{error}");
}
#[test]
fn decimal_physics_checkpoint_survives_raw_json_and_value_roundtrips_at_tick983() {
    let mut scene = scene();
    scene.entities.get_mut(FLOOR).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [0.1234, -0.6789, 0.2345],
            scale: [21.4321, 1.3579, 19.8765],
            ..Default::default()
        }),
    );
    scene.entities.get_mut(BALL).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [0.1234, 5.6789, -0.2345],
            scale: [0.7654; 3],
            ..Default::default()
        }),
    );
    scene.entities.get_mut(BALL).unwrap().components.insert(
        RIGID_BODY.into(),
        json!(RigidBody {
            mass: 1.2345,
            restitution: 0.2345,
            friction: 0.6789,
            velocity: [0.1234, 0.3456, -0.2345],
            gravity_scale: 0.9876,
            ..Default::default()
        }),
    );
    let make = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.build(scene.clone(), 17).unwrap()
    };
    let mut run = make();
    run.advance(983, InputState::default()).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    let raw = serde_json::to_string(&checkpoint).unwrap();
    let raw_roundtrip: engine_core::Checkpoint = serde_json::from_str(&raw).unwrap();
    assert_eq!(checkpoint, raw_roundtrip);
    let value_roundtrip: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let value_roundtrip: engine_core::Checkpoint =
        serde_json::from_str(&serde_json::to_string(&value_roundtrip).unwrap()).unwrap();
    assert_eq!(checkpoint, value_roundtrip);
    let mut from_raw = make();
    let mut from_value = make();
    from_raw.restore(raw_roundtrip).unwrap();
    from_value.restore(value_roundtrip).unwrap();
    for _ in 0..10 {
        run.step(InputState::default()).unwrap();
        from_raw.step(InputState::default()).unwrap();
        from_value.step(InputState::default()).unwrap();
        assert_eq!(run.snapshot().unwrap(), from_raw.snapshot().unwrap());
        assert_eq!(run.snapshot().unwrap(), from_value.snapshot().unwrap());
    }
}
#[test]
fn shape_proof_tracks_mass_overrides_and_legacy_material_updates_reconcile() {
    let mut run = engine();
    run.advance(2, InputState::default()).unwrap();
    {
        let state = run.world().resource::<PhysicsState>().unwrap();
        let link = &state.links[BALL];
        assert!(
            link.validated_shape
                .verify(&state.world.colliders[link.collider], link)
                .is_some()
        );
        assert!(link.validated_shape.clone().0.is_none());
        assert!(state.clean_no_motion_settings);
        assert!(state.clean_no_mass_properties);
        assert!(state.clean_no_physics_material);
    }
    // Editing legacy RigidBody friction/restitution without PhysicsMaterial3d
    // must still reconcile into Rapier even after clean_no_physics_material is set.
    let edited = run
        .edited_candidate(|world| {
            let mut body = world.get::<RigidBody>(BALL).unwrap().clone();
            body.friction = 0.9;
            body.restitution = 0.75;
            world.insert(BALL, body)
        })
        .unwrap();
    let mat = physics_material(edited.world(), BALL).unwrap();
    assert_eq!(mat.friction, 0.9);
    assert_eq!(mat.restitution, 0.75);

    // Attaching and removing BodyMassProperties3d keeps ShapeProof exact.
    let with_mass = edited
        .edited_candidate(|world| {
            world.insert(
                BALL,
                BodyMassProperties3d {
                    center_of_mass: Some([0.1, 0.0, 0.0]),
                    inertia: None,
                },
            )
        })
        .unwrap();
    {
        let state = with_mass.world().resource::<PhysicsState>().unwrap();
        let link = &state.links[BALL];
        assert!(!state.clean_no_mass_properties);
        let verified = link
            .validated_shape
            .verify(&state.world.colliders[link.collider], link)
            .expect("shape proof updated after mass override");
        assert_eq!(verified.local_com.to_array(), [0.1, 0.0, 0.0]);
    }
    let restored_mass = with_mass
        .edited_candidate(|world| {
            world.remove_component::<BodyMassProperties3d>(BALL)?;
            Ok(())
        })
        .unwrap();
    {
        let state = restored_mass.world().resource::<PhysicsState>().unwrap();
        let link = &state.links[BALL];
        assert!(state.clean_no_mass_properties);
        let verified = link
            .validated_shape
            .verify(&state.world.colliders[link.collider], link)
            .expect("shape proof updated after removing mass override");
        assert_eq!(verified.local_com.to_array(), [0.0, 0.0, 0.0]);
    }
}
#[test]
fn live_physics3d_validators_withhold_json_and_still_catch_geometry_and_parent_errors() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsTypesPlugin).unwrap();
    let present = BTreeSet::from([engine_model::TRANSFORM, RIGID_BODY, COLLIDER]);
    let withheld = builder
        .model_registry()
        .runtime_validation_components(&present);
    assert_eq!(
        withheld,
        BTreeSet::from([
            engine_model::TRANSFORM.into(),
            RIGID_BODY.into(),
            COLLIDER.into(),
        ])
    );

    let anchor_id = "10000000-0000-4000-8000-000000000099";
    let mut scene = scene();
    scene.entities.insert(
        anchor_id.into(),
        EntityDef {
            label: "Anchor".into(),
            parent: None,
            components: BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform::default()),
            )]),
        },
    );
    scene.entities.get_mut(BALL).unwrap().parent = Some(anchor_id.into());
    let engine = builder.build(scene, 0).unwrap();

    // Non-uniform capsule scale must still be rejected by engine.physics.geometry@1
    // while Transform, RigidBody, and Collider are all live-withheld.
    let err = engine
        .edited_candidate(|world| {
            world.insert(
                BALL,
                Collider {
                    shape: "capsule".into(),
                    sensor: false,
                },
            )?;
            let mut t = world.get::<Transform>(BALL).unwrap().clone();
            t.scale = [1.0, 2.0, 1.5];
            world.insert(BALL, t)
        })
        .err()
        .expect("invalid capsule scale must fail live physics_geometry check");
    assert!(err.contains("physics_geometry"), "{err}");

    // Non-uniform parent scale must still be rejected by engine.physics.scene@1
    // while ancestor Transform is live-withheld.
    let err = engine
        .edited_candidate(|world| {
            world.insert(
                anchor_id,
                Transform {
                    scale: [2.0, 1.0, 1.0],
                    ..Default::default()
                },
            )
        })
        .err()
        .expect("non-uniform parent scale must fail live physics_parent_transform check");
    assert!(err.contains("physics_parent_transform"), "{err}");
}

#[test]
fn streaming_physics_component_hash_matches_full_snapshot_hash() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    let mut engine = builder.build(scene(), 7).unwrap();
    for _ in 0..4 {
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine.state_hash().unwrap(),
            engine.snapshot().unwrap().state_hash
        );
    }
}

#[test]
fn wave44_physics3d_sync_determinism_checkpoint_sleeping_removed_and_scratch_caps() {
    let mut base_scene = scene();
    let anchor = "10000000-0000-4000-8000-000000000010";
    let parented = "10000000-0000-4000-8000-000000000011";
    let sensor = "10000000-0000-4000-8000-000000000012";
    let kinematic = "10000000-0000-4000-8000-000000000013";
    let removable = "10000000-0000-4000-8000-000000000014";
    let toggleable = "10000000-0000-4000-8000-000000000015";

    let body_entity = |label: &str,
                       pos: [f32; 3],
                       scale: [f32; 3],
                       kind: &str,
                       shape: &str,
                       is_sensor: bool,
                       parent: Option<&str>| EntityDef {
        label: label.into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: pos,
                    scale,
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: kind.into(),
                    ..Default::default()
                }),
            ),
            (
                COLLIDER.into(),
                json!(Collider {
                    shape: shape.into(),
                    sensor: is_sensor
                }),
            ),
        ]),
    };

    base_scene.entities.insert(
        anchor.into(),
        EntityDef {
            label: "Anchor".into(),
            parent: None,
            components: BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [4.0, 0.0, 0.0],
                    ..Default::default()
                }),
            )]),
        },
    );
    base_scene.entities.insert(
        parented.into(),
        body_entity(
            "ParentedBox",
            [0.0, 1.5, 0.0],
            [1.0; 3],
            "dynamic",
            "box",
            false,
            Some(anchor),
        ),
    );
    base_scene.entities.insert(
        sensor.into(),
        body_entity(
            "SensorZone",
            [0.0, 1.0, 0.0],
            [3.0, 2.0, 3.0],
            "fixed",
            "box",
            true,
            None,
        ),
    );
    base_scene.entities.insert(
        kinematic.into(),
        body_entity(
            "KinematicMover",
            [-4.0, 1.0, 0.0],
            [1.0; 3],
            "kinematic",
            "box",
            false,
            None,
        ),
    );
    base_scene.entities.insert(
        removable.into(),
        body_entity(
            "RemovableBall",
            [-2.0, 3.0, 0.0],
            [1.0; 3],
            "dynamic",
            "sphere",
            false,
            None,
        ),
    );
    base_scene.entities.insert(
        toggleable.into(),
        body_entity(
            "ToggleableBall",
            [2.0, 3.0, 0.0],
            [1.0; 3],
            "dynamic",
            "sphere",
            false,
            None,
        ),
    );
    for i in 0..4_u32 {
        let id = format!("10000000-0000-4000-8000-00000000002{i}");
        base_scene.entities.insert(
            id,
            body_entity(
                &format!("StackBox{i}"),
                [0.0, 1.0 + i as f32 * 1.15, 2.5],
                [1.0; 3],
                "dynamic",
                "box",
                false,
                None,
            ),
        );
    }

    let make = || {
        let mut builder = EngineBuilder::new();
        builder
            .add_plugin(engine_core::activation::ActivationPlugin)
            .unwrap();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.build(base_scene.clone(), 44).unwrap()
    };

    let mut run_a = make();
    let mut run_b = make();

    // Advance through falling, contacts, sensor entry, kinematic updates, deactivation, and removal.
    for tick in 0..45_u32 {
        if tick == 10 {
            let apply_kinematic = |w: &mut EngineWorld| {
                let mut t = w.get::<Transform>(kinematic).unwrap().clone();
                t.translation[0] += 0.25;
                w.insert(kinematic, t)
            };
            run_a = run_a.edited_candidate(apply_kinematic).unwrap();
            run_b = run_b.edited_candidate(apply_kinematic).unwrap();
        }
        if tick == 20 {
            let toggle = |w: &mut EngineWorld| w.set_entity_active(toggleable, false);
            run_a = run_a.edited_candidate(toggle).unwrap();
            run_b = run_b.edited_candidate(toggle).unwrap();
        }
        if tick == 30 {
            let despawn_and_reactivate = |w: &mut EngineWorld| {
                w.despawn(removable)?;
                w.set_entity_active(toggleable, true)
            };
            run_a = run_a.edited_candidate(despawn_and_reactivate).unwrap();
            run_b = run_b.edited_candidate(despawn_and_reactivate).unwrap();
        }
        run_a.step(InputState::default()).unwrap();
        run_b.step(InputState::default()).unwrap();
    }

    assert_eq!(
        run_a.snapshot().unwrap().state_hash,
        run_b.snapshot().unwrap().state_hash
    );

    // Checkpoint save/restore parity across sleeping/settled and active ticks.
    let cp = run_a.checkpoint().unwrap();
    let mut restored = make();
    restored
        .restore(serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap())
        .unwrap();
    run_a.advance(60, InputState::default()).unwrap();
    restored.advance(60, InputState::default()).unwrap();
    assert_eq!(
        run_a.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );
    assert!(
        !restored
            .world()
            .resource::<PhysicsState>()
            .unwrap()
            .links
            .contains_key(removable)
    );

    // Verify bounded capacity enforcement on SimulationScratch3d.
    SIMULATION_SCRATCH_3D.with(|cell| {
        let mut s = cell.borrow_mut();
        s.step_updates.reserve(MAX_SCRATCH_CAP_3D * 2);
        s.current_pair_indices.reserve(MAX_SCRATCH_CAP_3D * 2);
    });
    restored.step(InputState::default()).unwrap();
    for cap in simulation_scratch_3d_capacities() {
        assert!(
            cap <= MAX_SCRATCH_CAP_3D,
            "SimulationScratch3d capacity {cap} exceeded cap {MAX_SCRATCH_CAP_3D}"
        );
    }
}

#[test]
fn wave50_character_query_cache_parity_invalidation_and_bounded_scratch() {
    let floor = "20000000-0000-4000-8000-000000000001";
    let platform = "20000000-0000-4000-8000-000000000002";
    let dyn_box = "20000000-0000-4000-8000-000000000003";
    let char_a = "20000000-0000-4000-8000-000000000004";
    let char_b = "20000000-0000-4000-8000-000000000005";

    let mut entities = BTreeMap::new();
    entities.insert(
        floor.into(),
        EntityDef {
            label: "Floor".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0., -0.5, 0.],
                        scale: [40., 1., 40.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );
    entities.insert(
        platform.into(),
        EntityDef {
            label: "MovingPlatform".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [5., 0.25, 0.],
                        scale: [4., 0.5, 4.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "kinematic".into(),
                        velocity: [1.0, 0., 0.],
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
                (
                    CHARACTER_PLATFORM.into(),
                    json!(CharacterPlatform::default()),
                ),
            ]),
        },
    );
    entities.insert(
        dyn_box.into(),
        EntityDef {
            label: "DynamicBox".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0., 2.0, 3.0],
                        scale: [1., 1., 1.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "dynamic".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );
    for (id, pos, vel) in [
        (char_a, [-2.0, 1.0, 0.0], [2.5, 0.0]),
        (char_b, [5.0, 1.5, 0.0], [0.5, 0.0]),
    ] {
        entities.insert(
            id.into(),
            EntityDef {
                label: "Character".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: pos,
                            scale: [0.8, 1.8, 0.8],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "kinematic".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "capsule".into(),
                            sensor: false,
                        }),
                    ),
                    (
                        CHARACTER_CONTROLLER.into(),
                        json!(CharacterController::default()),
                    ),
                    (
                        CHARACTER_MOTOR.into(),
                        json!(CharacterMotor {
                            desired_velocity: vel,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }

    let scene = Scene {
        schema_version: 1,
        id: "20000000-0000-4000-9000-000000000000".into(),
        label: "Wave50 Character Cache Parity".into(),
        entities,
    };
    let make = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.build(scene.clone(), 50).unwrap()
    };

    let mut run_cached = make();
    run_cached.advance(20, InputState::default()).unwrap();
    assert!(
        run_cached
            .world()
            .resource::<PhysicsState>()
            .unwrap()
            .character_cache
            .is_some()
    );
    let cp = run_cached.checkpoint().unwrap();

    // Cold restore starts with `character_cache == None` and must produce 100%
    // bit-exact identical continuation hashes across 30 more ticks.
    let mut run_restored = make();
    run_restored.restore(cp).unwrap();
    assert!(
        run_restored
            .world()
            .resource::<PhysicsState>()
            .unwrap()
            .character_cache
            .is_none()
    );

    let caps_warmup = character::character_scratch_3d_capacities();
    for _ in 0..30 {
        run_cached.step(InputState::default()).unwrap();
        run_restored.step(InputState::default()).unwrap();
        assert_eq!(
            run_cached.state_hash().unwrap(),
            run_restored.state_hash().unwrap()
        );
    }
    assert_eq!(
        run_cached.checkpoint().unwrap().checksum,
        run_restored.checkpoint().unwrap().checksum
    );

    // Steady-state scratch capacities must not grow and stay bounded.
    let caps_steady = character::character_scratch_3d_capacities();
    assert_eq!(caps_warmup, caps_steady);
    for (idx, cap) in caps_steady.iter().enumerate() {
        let limit = if idx == 4 { 128 * 4 } else { 128 };
        assert!(
            *cap <= limit,
            "character scratch[{idx}] cap {cap} > {limit}"
        );
    }
}

#[test]
fn awake_physics3d_wake_on_impulse_teleport_collision_and_restore_parity() {
    use engine_core::body_controls::BodyCommand;
    use engine_core::deferred_commands::EntityLifetime;

    const SLEEP_IMPULSE: &str = "55010000-0000-4000-8000-000000000001";
    const SLEEP_TELEPORT: &str = "55010000-0000-4000-8000-000000000002";
    const SLEEP_COLLIDE: &str = "55010000-0000-4000-8000-000000000003";
    const PROJECTILE: &str = "55010000-0000-4000-8000-000000000004";

    let mut entities = BTreeMap::new();
    // 128 fixed static obstacles
    for i in 0..128usize {
        let id = format!("55020000-0000-4000-8000-{i:012}");
        entities.insert(
            id,
            EntityDef {
                label: format!("Fixed {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [(i % 16) as f32 * 4.0, -5.0, (i / 16) as f32 * 4.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "fixed".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
    }
    // 64 sleeping-eligible zero-gravity dynamic bodies
    for i in 0..64usize {
        let id = format!("55030000-0000-4000-8000-{i:012}");
        entities.insert(
            id,
            EntityDef {
                label: format!("Sleeper {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [
                                (i % 8) as f32 * 4.0 + 40.0,
                                10.0,
                                (i / 8) as f32 * 4.0 + 40.0,
                            ],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            gravity_scale: 0.0,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
    }
    // 3 designated sleeping test targets + 1 projectile placed clear of them initially
    for (id, pos, vel) in [
        (SLEEP_IMPULSE, [0.0, 20.0, 0.0], [0.0, 0.0, 0.0]),
        (SLEEP_TELEPORT, [10.0, 20.0, 0.0], [0.0, 0.0, 0.0]),
        (SLEEP_COLLIDE, [20.0, 20.0, 0.0], [0.0, 0.0, 0.0]),
        (PROJECTILE, [20.0, 20.0, -25.0], [0.0, 0.0, 0.0]),
    ] {
        entities.insert(
            id.into(),
            EntityDef {
                label: id.into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: pos,
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            gravity_scale: 0.0,
                            velocity: vel,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
    }
    // 4 continuously awake orbiting/moving bodies
    for i in 0..4usize {
        let id = format!("55040000-0000-4000-8000-{i:012}");
        entities.insert(
            id,
            EntityDef {
                label: format!("Awake {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [-20.0 - i as f32 * 5.0, 30.0, 0.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            gravity_scale: 0.0,
                            velocity: [0.0, 0.0, 3.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
    }

    let scene = Scene {
        schema_version: 1,
        id: "55000000-0000-4000-8000-000000000000".into(),
        label: "Awake 3D physics wake and restore parity".into(),
        entities,
    };
    let make = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.build(scene.clone(), 55).unwrap()
    };

    let mut engine = make();
    // Advance until zero-gravity stationary bodies fall asleep.
    engine.advance(160, InputState::default()).unwrap();
    for id in [SLEEP_IMPULSE, SLEEP_TELEPORT, SLEEP_COLLIDE] {
        assert!(
            body_motion(engine.world(), id).unwrap().sleeping,
            "expected {id} to be sleeping before wake stimulus"
        );
    }

    // 1. Wake-on-impulse via BodyCommand::Impulse
    let imp_gen = body_motion(engine.world(), SLEEP_IMPULSE)
        .unwrap()
        .target
        .generation;
    engine = engine
        .edited_candidate(|w| {
            queue_body_command(
                w,
                &EntityLifetime {
                    entity_id: SLEEP_IMPULSE.into(),
                    generation: imp_gen,
                },
                BodyCommand::Impulse {
                    impulse: [6.0, 0.0, 0.0],
                    point: None,
                },
            )?;
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert!(!body_motion(engine.world(), SLEEP_IMPULSE).unwrap().sleeping);
    assert!(
        engine
            .world()
            .get::<Transform>(SLEEP_IMPULSE)
            .unwrap()
            .translation[0]
            > 0.01
    );
    assert!(
        engine
            .world()
            .get::<RigidBody>(SLEEP_IMPULSE)
            .unwrap()
            .velocity[0]
            > 1.0
    );

    // 2. Wake-on-teleport via Transform edit
    engine = engine
        .edited_candidate(|w| {
            let mut t = w.get::<Transform>(SLEEP_TELEPORT).unwrap().clone();
            t.translation = [14.5, 22.0, -3.0];
            w.insert(SLEEP_TELEPORT, t)
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let teleported_t = engine.world().get::<Transform>(SLEEP_TELEPORT).unwrap();
    assert_eq!(teleported_t.translation, [14.5, 22.0, -3.0]);
    let state = engine.world().resource::<PhysicsState>().unwrap();
    let link = state.links.get(SLEEP_TELEPORT).unwrap();
    let rapier_pos = state.world.bodies[link.body].translation().to_array();
    assert!((rapier_pos[0] - 14.5).abs() < 1e-4);
    assert!((rapier_pos[1] - 22.0).abs() < 1e-4);
    assert!((rapier_pos[2] + 3.0).abs() < 1e-4);

    // 3. Wake-on-collision via projectile moving into sleeping SLEEP_COLLIDE
    let proj_gen = body_motion(engine.world(), PROJECTILE)
        .unwrap()
        .target
        .generation;
    engine = engine
        .edited_candidate(|w| {
            let mut t = w.get::<Transform>(PROJECTILE).unwrap().clone();
            t.translation = [20.0, 20.0, -3.0];
            w.insert(PROJECTILE, t)?;
            queue_body_command(
                w,
                &EntityLifetime {
                    entity_id: PROJECTILE.into(),
                    generation: proj_gen,
                },
                BodyCommand::SetVelocity {
                    linear: [0.0, 0.0, 15.0],
                    angular: [0.0; 3],
                },
            )?;
            Ok(())
        })
        .unwrap();
    engine.advance(20, InputState::default()).unwrap();
    assert!(
        !body_motion(engine.world(), SLEEP_COLLIDE).unwrap().sleeping,
        "SLEEP_COLLIDE must wake on collision"
    );
    assert!(
        engine
            .world()
            .get::<Transform>(SLEEP_COLLIDE)
            .unwrap()
            .translation[2]
            > 0.1,
        "SLEEP_COLLIDE ECS transform must advance after collision wake"
    );

    // 4. fast_restore + JSON restore parity across 30 continuation ticks
    let fast_snap = engine.fast_snapshot().unwrap();
    let json_cp: engine_core::Checkpoint =
        serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
            .unwrap();
    let mut json_engine = make();
    json_engine.restore(json_cp).unwrap();

    let mut live_hashes = Vec::with_capacity(30);
    for _ in 0..30 {
        engine.step(InputState::default()).unwrap();
        json_engine.step(InputState::default()).unwrap();
        let h_live = engine.state_hash().unwrap();
        assert_eq!(h_live, json_engine.state_hash().unwrap());
        live_hashes.push(h_live);
    }
    let cp_live = engine.checkpoint().unwrap();
    assert_eq!(cp_live.checksum, json_engine.checkpoint().unwrap().checksum);

    engine.fast_restore(&fast_snap).unwrap();
    for expected_hash in &live_hashes {
        engine.step(InputState::default()).unwrap();
        assert_eq!(&engine.state_hash().unwrap(), expected_hash);
    }
    assert_eq!(cp_live.checksum, engine.checkpoint().unwrap().checksum);
}

#[test]
fn parallel_character_vehicle_and_smoothing_exact_1t_mt_determinism() {
    // Part A: 16 3D characters (>= PARALLEL_CHARACTER_THRESHOLD3D = 8),
    // including head-on colliding pairs (triggering exact conflict fallback)
    // and spaced characters (exercising the parallel path).
    let mut char_entities = BTreeMap::new();
    char_entities.insert(
        "55100000-0000-4000-8000-000000000000".into(),
        EntityDef {
            label: "Floor".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0.0, -1.0, 0.0],
                        scale: [200.0, 2.0, 200.0],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );
    // 4 colliding pairs + 8 spaced characters = 16 active characters
    for i in 0..16usize {
        let id = format!("55110000-0000-4000-8000-{i:012}");
        let (pos, vel, jump) = if i < 8 {
            let pair = i / 2;
            let side = if i % 2 == 0 { -0.65 } else { 0.65 };
            let vx = if i % 2 == 0 { 4.0 } else { -4.0 };
            ([side + pair as f32 * 6.0, 1.0, -10.0], [vx, 0.0], false)
        } else {
            let k = i - 8;
            (
                [(k % 4) as f32 * 5.0 - 7.5, 1.0, (k / 4) as f32 * 5.0 + 5.0],
                [2.5, if k % 2 == 0 { 1.5 } else { -1.5 }],
                k % 3 == 0,
            )
        };
        char_entities.insert(
            id,
            EntityDef {
                label: format!("Char {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: pos,
                            scale: [0.8, 1.8, 0.8],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "kinematic".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "capsule".into(),
                            sensor: false,
                        }),
                    ),
                    (
                        CHARACTER_CONTROLLER.into(),
                        json!(CharacterController::default()),
                    ),
                    (
                        CHARACTER_MOTOR.into(),
                        json!(CharacterMotor {
                            desired_velocity: vel,
                            jump,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }
    let char_scene = Scene {
        schema_version: 1,
        id: "55100000-0000-4000-8000-0000000000ff".into(),
        label: "Parallel 3D characters 1T vs MT".into(),
        entities: char_entities,
    };
    let make_char = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.build(char_scene.clone(), 101).unwrap()
    };
    let mut seq_char = make_char();
    let mut par_char = make_char();
    for _ in 0..25 {
        character::set_force_sequential_character_sweeps(true);
        seq_char.step(InputState::default()).unwrap();
        character::set_force_sequential_character_sweeps(false);
        par_char.step(InputState::default()).unwrap();
        assert_eq!(
            seq_char.state_hash().unwrap(),
            par_char.state_hash().unwrap()
        );
    }
    assert_eq!(
        seq_char.checkpoint().unwrap().checksum,
        par_char.checkpoint().unwrap().checksum
    );

    // Part B: 6 vehicles x 4 wheels = 24 wheel queries (>= PARALLEL_QUERY_THRESHOLD3D)
    // mixing Ray, Sphere, and Cylinder wheel contact shapes.
    let mut veh_entities = BTreeMap::new();
    veh_entities.insert(
        "55200000-0000-4000-8000-000000000000".into(),
        EntityDef {
            label: "Road".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0.0, -1.0, 0.0],
                        scale: [200.0, 2.0, 200.0],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );
    for i in 0..6usize {
        let id = format!("55210000-0000-4000-8000-{i:012}");
        let contact = match i % 3 {
            0 => WheelContact::Ray,
            1 => WheelContact::Sphere,
            _ => WheelContact::Cylinder { width: 0.35 },
        };
        let wheels = [
            [-0.7, 0.0, 0.9],
            [0.7, 0.0, 0.9],
            [-0.7, 0.0, -0.9],
            [0.7, 0.0, -0.9],
        ]
        .into_iter()
        .enumerate()
        .map(|(w_idx, connection)| VehicleWheel {
            contact: contact.clone(),
            inertia: 1.0,
            connection,
            radius: 0.25,
            suspension_length: 0.7,
            spring: 1500.0,
            damping: 100.0,
            max_suspension_force: 2000.0,
            friction: 1.5,
            driven: true,
            steering: w_idx < 2,
        })
        .collect();
        let vehicle_comp = Vehicle {
            drivetrain: None,
            wheels,
            engine_force: 120.0,
            brake_force: 800.0,
            max_steer: 0.6,
            groups: CollisionGroups::default(),
        };
        veh_entities.insert(
            id,
            EntityDef {
                label: format!("Car {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [i as f32 * 6.0 - 15.0, 0.9, 0.0],
                            scale: [1.6, 0.6, 2.4],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                    (VEHICLE.into(), json!(vehicle_comp)),
                    (
                        VEHICLE_CONTROL.into(),
                        json!(VehicleControl {
                            throttle: 0.6,
                            steering: if i % 2 == 0 { 0.2 } else { -0.15 },
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }
    let veh_scene = Scene {
        schema_version: 1,
        id: "55200000-0000-4000-8000-0000000000ff".into(),
        label: "Parallel 3D vehicle wheel queries 1T vs MT".into(),
        entities: veh_entities,
    };
    let make_veh = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.build(veh_scene.clone(), 102).unwrap()
    };
    let mut seq_veh = make_veh();
    let mut par_veh = make_veh();
    for _ in 0..15 {
        vehicle::set_force_sequential_vehicle_queries(true);
        seq_veh.step(InputState::default()).unwrap();
        vehicle::set_force_sequential_vehicle_queries(false);
        par_veh.step(InputState::default()).unwrap();
        assert_eq!(seq_veh.state_hash().unwrap(), par_veh.state_hash().unwrap());
    }
    assert_eq!(
        seq_veh.checkpoint().unwrap().checksum,
        par_veh.checkpoint().unwrap().checksum
    );

    // Part C: smooth_routes_batch with 16 routes (>= PARALLEL_SMOOTHING_THRESHOLD3D = 8)
    let id_for = |n: usize| format!("55300000-0000-4000-8000-{n:012x}");
    let mut mesh = engine_features::NavigationMesh {
        regions: BTreeMap::new(),
        portals: BTreeMap::new(),
        links: BTreeMap::new(),
    };
    let clearance = engine_features::NavigationClearance {
        radius: 0.5,
        height: 2.0,
    };
    let grid_n = 6usize;
    for z in 0..grid_n {
        for x in 0..grid_n {
            let region = 1 + z * grid_n + x;
            let (left, right, bottom, top) = (x as f32, x as f32 + 1.0, z as f32, z as f32 + 1.0);
            mesh.regions.insert(
                id_for(region),
                engine_features::NavigationRegion {
                    vertices: vec![
                        [left, 0.0, bottom],
                        [left, 0.0, top],
                        [right, 0.0, top],
                        [right, 0.0, bottom],
                    ],
                    clearance,
                },
            );
            for (exists, neighbor, endpoints) in [
                (
                    x + 1 < grid_n,
                    region + 1,
                    [[right, 0.0, bottom], [right, 0.0, top]],
                ),
                (
                    z + 1 < grid_n,
                    region + grid_n,
                    [[left, 0.0, top], [right, 0.0, top]],
                ),
            ] {
                if exists {
                    mesh.portals.insert(
                        id_for(10_000 + mesh.portals.len()),
                        engine_features::NavigationPortal {
                            from: id_for(region),
                            to: id_for(neighbor),
                            endpoints,
                            bidirectional: true,
                        },
                    );
                }
            }
        }
    }
    let prepared = engine_features::PreparedNavigation::from_mesh(&mesh).unwrap();
    let profile = engine_features::NavigationQueryProfile {
        radius: 0.4,
        height: 1.8,
        max_slope_degrees: 45.0,
    };
    let settings = engine_features::NavigationPathSmoothing::default();
    let routes: Vec<_> = (0..16usize)
        .map(|i| {
            let sx = 0.25 + (i % 4) as f32 * 0.4;
            let sz = 0.25 + (i / 4) as f32 * 0.4;
            let gx = 5.75 - (i % 4) as f32 * 0.4;
            let gz = 5.75 - (i / 4) as f32 * 0.4;
            let req = engine_features::NavigationRouteRequest {
                traversal: None,
                excluded_links: BTreeSet::new(),
                start: [sx, 0.0, sz],
                goal: [gx, 0.0, gz],
                profile,
                max_projection_distance: 1.0,
                max_visited: 512,
                excluded_regions: BTreeSet::new(),
            };
            prepared.route(&req).unwrap()
        })
        .collect();
    let reqs: Vec<_> = routes.iter().map(|r| (r, settings)).collect();
    let batch_paths = smooth_routes_batch(&prepared, &reqs).unwrap();
    let seq_paths: Vec<_> = routes
        .iter()
        .map(|r| prepared.smooth_route(r, settings).unwrap())
        .collect();
    assert_eq!(batch_paths, seq_paths);
}

#[test]
fn tilting_platform_riders_match_sequential_order_exactly() {
    const DECK: &str = "55200000-0000-4000-8000-000000000000";
    let entity = |translation: [f32; 3], scale: [f32; 3], shape: &str| EntityDef {
        label: shape.into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation,
                    scale,
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: "kinematic".into(),
                    ..Default::default()
                }),
            ),
            (COLLIDER.into(), json!({"shape": shape, "sensor": false})),
        ]),
    };
    let mut deck = entity([0., -0.2, 0.], [24., 0.4, 8.], "box");
    deck.components.insert(
        CHARACTER_PLATFORM.into(),
        json!({"rotating": true, "tilting": true}),
    );
    let mut entities = BTreeMap::from([(DECK.to_string(), deck)]);
    // Sixteen riders 5 cm apart, half of them walking into their neighbours.
    for i in 0..16usize {
        let position = [(i % 8) as f32 * 0.85 - 3., 0.92, (i / 8) as f32 * 0.85];
        let mut rider = entity(position, [0.8, 1.8, 0.8], "capsule");
        rider.components.insert(
            CHARACTER_CONTROLLER.into(),
            json!(CharacterController::default()),
        );
        let speed = if i % 4 < 2 { 0. } else { 2. - i as f32 * 0.25 };
        rider.components.insert(
            CHARACTER_MOTOR.into(),
            json!(CharacterMotor {
                desired_velocity: [speed, 0.5 * speed],
                jump: i == 5,
                ..Default::default()
            }),
        );
        // Riders with and without retained momentum share the deck.
        if i % 3 == 0 {
            rider
                .components
                .insert(CHARACTER_RIDE.into(), json!(CharacterRide::default()));
        }
        entities.insert(format!("55210000-0000-4000-8000-{i:012}"), rider);
    }
    let scene = Scene {
        schema_version: 1,
        id: "55200000-0000-4000-8000-0000000000ff".into(),
        label: "Tilting riders 1T vs MT".into(),
        entities,
    };
    let make = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_system(
            engine_core::SystemDescriptor::new("test.tilt").before("physics.step"),
            |world, context| {
                use engine_core::kinematic_commands::*;
                let done: Vec<_> = world
                    .resource::<KinematicCommands<3>>()
                    .unwrap()
                    .records
                    .iter()
                    .filter(|record| record.outcome.is_some())
                    .map(|record| record.id)
                    .collect();
                for id in done {
                    acknowledge_kinematic_command::<3>(world, id)?;
                }
                for i in [0, 3, 9, 12] {
                    let id = format!("55210000-0000-4000-8000-{i:012}");
                    world.get_mut::<CharacterMotor>(&id).unwrap().jump = context.tick % 55 == i;
                }
                // Rest every fourth stretch: riders then leave the shared frame.
                if context.tick % 80 >= 60 {
                    return Ok(());
                }
                let axis = if context.tick % 80 < 30 { 1. } else { -1. };
                let deck = world.entity_lifetime(DECK).unwrap();
                queue_platform_move(
                    world,
                    &deck,
                    engine_core::rotation_move::RotationMove {
                        displacement: [0.08, 0., 0.02],
                        pivot: [0.; 3],
                        axis: [0., 0., axis],
                        angle: 0.003,
                        max_pair_tests: 1024,
                        max_samples: 1024,
                    },
                )
                .map(|_| ())
            },
        )
        .unwrap();
        b.build(scene.clone(), 101).unwrap()
    };
    let (mut sequential, mut parallel) = (make(), make());
    for _ in 0..160 {
        character::set_force_sequential_character_sweeps(true);
        sequential.step(InputState::default()).unwrap();
        character::set_force_sequential_character_sweeps(false);
        parallel.step(InputState::default()).unwrap();
        assert_eq!(
            sequential.state_hash().unwrap(),
            parallel.state_hash().unwrap()
        );
    }
}

#[test]
fn fast_restore_and_sync_patched_physics_preserves_tilting_ride_and_determinism() {
    const DECK: &str = "55300000-0000-4000-8000-000000000001";
    const RIDER: &str = "55300000-0000-4000-8000-000000000002";
    const PROP: &str = "55300000-0000-4000-8000-000000000003";

    let scene = Scene {
        schema_version: 1,
        id: "55300000-0000-4000-8000-0000000000ff".into(),
        label: "FastSnapshot compact patch physics consistency".into(),
        entities: BTreeMap::from([
            (
                DECK.into(),
                EntityDef {
                    label: "TiltingDeck".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [0., -0.25, 0.],
                                scale: [16., 0.5, 16.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "kinematic".into(),
                                ..Default::default()
                            }),
                        ),
                        (COLLIDER.into(), json!({"shape": "box", "sensor": false})),
                        (
                            CHARACTER_PLATFORM.into(),
                            json!({"rotating": true, "tilting": true}),
                        ),
                    ]),
                },
            ),
            (
                RIDER.into(),
                EntityDef {
                    label: "Rider".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [1.5, 0.92, -0.5],
                                scale: [0.8, 1.8, 0.8],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "kinematic".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!({"shape": "capsule", "sensor": false}),
                        ),
                        (
                            CHARACTER_CONTROLLER.into(),
                            json!(CharacterController::default()),
                        ),
                        (CHARACTER_MOTOR.into(), json!(CharacterMotor::default())),
                        (CHARACTER_RIDE.into(), json!(CharacterRide::default())),
                    ]),
                },
            ),
            (
                PROP.into(),
                EntityDef {
                    label: "DynamicCrate".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [-2.0, 2.5, 1.0],
                                scale: [0.8, 0.8, 0.8],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "dynamic".into(),
                                mass: 2.0,
                                ..Default::default()
                            }),
                        ),
                        (COLLIDER.into(), json!({"shape": "box", "sensor": false})),
                    ]),
                },
            ),
        ]),
    };

    fn drive_deck_full(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
        drive_deck_scaled(world, context, 1.0)
    }

    fn drive_deck_predicted(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
        drive_deck_scaled(world, context, 0.75)
    }

    fn drive_deck_scaled(
        world: &mut EngineWorld,
        context: &TickContext,
        pitch_scale: f32,
    ) -> Result<(), String> {
        use engine_core::kinematic_commands::*;
        let done: Vec<_> = world
            .resource::<KinematicCommands<3>>()
            .unwrap()
            .records
            .iter()
            .filter(|record| record.outcome.is_some())
            .map(|record| record.id)
            .collect();
        for id in done {
            acknowledge_kinematic_command::<3>(world, id)?;
        }
        if context.tick < 8 {
            return Ok(());
        }
        let sign = if (context.tick / 25).is_multiple_of(2) {
            1.
        } else {
            -1.
        };
        let deck = world.entity_lifetime(DECK).unwrap();
        queue_platform_move(
            world,
            &deck,
            engine_core::rotation_move::RotationMove {
                displacement: [0.05 * pitch_scale, 0.0, 0.02 * pitch_scale],
                pivot: [0.; 3],
                axis: [0.0, 0.6 * sign, 0.8 * sign],
                angle: 0.004 * pitch_scale,
                max_pair_tests: 1024,
                max_samples: 1024,
            },
        )
        .map(|_| ())
    }

    let build_engine = |driver: fn(&mut EngineWorld, &TickContext) -> Result<(), String>| {
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_system(
            engine_core::SystemDescriptor::new("test.patch_tilt").before("physics.step"),
            driver,
        )
        .unwrap();
        b.build(scene.clone(), 42).unwrap()
    };

    let mut auth = build_engine(drive_deck_full);
    let mut pred_a = build_engine(drive_deck_predicted);
    let mut pred_b = build_engine(drive_deck_predicted);

    for _ in 0..20 {
        auth.step(InputState::default()).unwrap();
        pred_a.step(InputState::default()).unwrap();
        pred_b.step(InputState::default()).unwrap();
    }

    // Capture snapshots at tick 20, then advance predictions further before rewinding.
    let snap_a = pred_a.fast_snapshot().unwrap();
    let snap_b = pred_b.fast_snapshot().unwrap();
    let auth_deck = auth.world().get::<Transform>(DECK).unwrap().clone();
    let auth_rider_t = auth.world().get::<Transform>(RIDER).unwrap().clone();
    let auth_rider_ride = auth.world().get::<CharacterRide>(RIDER).unwrap().clone();
    let auth_rider_motor = auth.world().get::<CharacterMotor>(RIDER).unwrap().clone();
    let auth_prop_t = auth.world().get::<Transform>(PROP).unwrap().clone();
    let auth_prop_vel = auth.world().get::<RigidBody>(PROP).unwrap().velocity;
    let auth_prop_angvel = body_angular_velocity(auth.world(), PROP).unwrap();
    assert!(
        auth_rider_ride.attachment.is_some(),
        "rider must be attached to the tilting deck at snapshot tick"
    );

    for _ in 0..8 {
        pred_a.step(InputState::default()).unwrap();
        pred_b.step(InputState::default()).unwrap();
    }

    let apply_patch = |engine: &mut engine_core::Engine, snap: &engine_core::FastSnapshot| {
        engine.fast_restore(snap).unwrap();
        let patched = engine
            .edited_candidate(|w| {
                *w.get_mut::<Transform>(DECK).unwrap() = auth_deck.clone();
                *w.get_mut::<Transform>(RIDER).unwrap() = auth_rider_t.clone();
                *w.get_mut::<CharacterRide>(RIDER).unwrap() = auth_rider_ride.clone();
                let motor = w.get_mut::<CharacterMotor>(RIDER).unwrap();
                motor.grounded = auth_rider_motor.grounded;
                motor.vertical_velocity = auth_rider_motor.vertical_velocity;
                motor.support = auth_rider_motor.support.clone();
                motor.ground_normal = auth_rider_motor.ground_normal;
                *w.get_mut::<Transform>(PROP).unwrap() = auth_prop_t.clone();
                w.get_mut::<RigidBody>(PROP).unwrap().velocity = auth_prop_vel;
                sync_patched_physics(w, &[(PROP, auth_prop_angvel)])
            })
            .unwrap();
        *engine = patched;
        // Checkpoint serialization/validation must succeed immediately after patching.
        let _ = engine.checkpoint().unwrap();
    };

    apply_patch(&mut pred_a, &snap_a);
    apply_patch(&mut pred_b, &snap_b);
    assert_eq!(pred_a.state_hash().unwrap(), pred_b.state_hash().unwrap());

    // Step 30 more ticks on the rotating/pitching deck: zero NaN, zero rider fall-through,
    // and bit-exact determinism across independent runs.
    for _ in 0..30 {
        pred_a.step(InputState::default()).unwrap();
        pred_b.step(InputState::default()).unwrap();
        let rt = pred_a.world().get::<Transform>(RIDER).unwrap();
        let dt = pred_a.world().get::<Transform>(DECK).unwrap();
        assert!(rt.translation.iter().all(|v| v.is_finite()));
        assert!(rt.rotation.iter().all(|v| v.is_finite()));
        assert!(
            rt.translation[1] > dt.translation[1],
            "rider must not fall through tilting deck (rider_y={}, deck_y={})",
            rt.translation[1],
            dt.translation[1]
        );
        assert!(
            pred_a
                .world()
                .get::<CharacterRide>(RIDER)
                .unwrap()
                .attachment
                .is_some(),
            "rider must remain attached to tilting deck after compact patch"
        );
        assert_eq!(pred_a.state_hash().unwrap(), pred_b.state_hash().unwrap());
    }
}

#[test]
fn complex_colliders_perform_zero_steady_state_quickhulls_and_reject_invalid_edits() {
    const CONVEX_ID: &str = "10000000-0000-4000-8000-000000000011";
    const COMPOUND_ID: &str = "10000000-0000-4000-8000-000000000012";
    const TRIMESH_ID: &str = "10000000-0000-4000-8000-000000000013";
    const TERRAIN_ID: &str = "10000000-0000-4000-8000-000000000014";
    const DYNAMIC_MAT_ID: &str = "10000000-0000-4000-8000-000000000015";

    let tetra = vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    let terrain = engine_model::TerrainDefinition {
        holes: vec![],
        lod_transition: 0.,
        samples: [5, 5],
        size: [10., 10.],
        heights: vec![0.; 25],
        layers: vec![engine_model::TerrainLayer {
            texture: None,
            color: [0.5; 3],
            roughness: 0.8,
            metallic: 0.,
        }],
        weights: vec![],
        lod_distances: vec![10., 20.],
    };
    let complex_scene = Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000099".into(),
        label: "Complex collider caching".into(),
        entities: BTreeMap::from([
            (
                CONVEX_ID.into(),
                EntityDef {
                    label: "StaticHull".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [-4., 0.5, 0.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "fixed".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!(Collider {
                                shape: "convex_hull".into(),
                                sensor: false
                            }),
                        ),
                        (
                            CONVEX_COLLIDER.into(),
                            json!(ConvexCollider {
                                vertices: tetra.clone()
                            }),
                        ),
                    ]),
                },
            ),
            (
                COMPOUND_ID.into(),
                EntityDef {
                    label: "DynamicCompound".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [0., 4., 0.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "dynamic".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!(Collider {
                                shape: "compound".into(),
                                sensor: false
                            }),
                        ),
                        (
                            COMPOUND_COLLIDER.into(),
                            json!(CompoundCollider {
                                parts: vec![
                                    ColliderPart3d {
                                        shape: ConvexShape3d::Hull {
                                            vertices: tetra.clone()
                                        },
                                        translation: [-0.5, 0., 0.],
                                        rotation: [0., 0., 0., 1.],
                                    },
                                    ColliderPart3d {
                                        shape: ConvexShape3d::Box {
                                            size: [1., 0.5, 1.]
                                        },
                                        translation: [0.5, 0., 0.],
                                        rotation: [0., 0., 0., 1.],
                                    },
                                ]
                            }),
                        ),
                    ]),
                },
            ),
            (
                TRIMESH_ID.into(),
                EntityDef {
                    label: "StaticTriMesh".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [4., 0., 0.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "fixed".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!(Collider {
                                shape: "trimesh".into(),
                                sensor: false
                            }),
                        ),
                        (
                            TRIMESH_COLLIDER.into(),
                            json!(TriMeshCollider {
                                vertices: vec![
                                    [0., 0., 0.],
                                    [2., 0., 0.],
                                    [0., 0., 2.],
                                    [2., 0., 2.],
                                ],
                                triangles: vec![[0, 1, 2], [1, 3, 2]],
                            }),
                        ),
                    ]),
                },
            ),
            (
                TERRAIN_ID.into(),
                EntityDef {
                    label: "StaticTerrain".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [0., -0.5, 0.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "fixed".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!(Collider {
                                shape: "heightfield".into(),
                                sensor: false
                            }),
                        ),
                        (engine_model::TERRAIN.into(), json!(terrain)),
                    ]),
                },
            ),
            (
                DYNAMIC_MAT_ID.into(),
                EntityDef {
                    label: "MaterialBall".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [2., 3., 0.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "dynamic".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!(Collider {
                                shape: "sphere".into(),
                                sensor: false
                            }),
                        ),
                        (
                            PHYSICS_MATERIAL.into(),
                            json!(PhysicsMaterial3d {
                                friction: Some(0.75),
                                restitution: Some(0.2),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    };

    // Use Periodic validation (the release policy) so end-of-step validation runs
    // component-local dirty checks while `physics.step()` + `reconcile()` own all
    // per-tick geometry checks — proving 0 QuickHulls and 0 validate_shape calls
    // on steady-state ticks AND immediate rejection of invalid edits on the exact tick!
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("test.nudge_unrelated").before("physics.step"),
            |world, ctx| {
                if (1..=6).contains(&ctx.tick) {
                    world.get_mut::<RigidBody>(DYNAMIC_MAT_ID).unwrap().velocity[0] = 0.25;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(complex_scene.clone(), 7).unwrap();
    run.set_validation_policy(engine_core::ValidationPolicy::Periodic { every: 300 })
        .unwrap();

    // Verify cached budget totals match ground truth after initialization.
    {
        let p = run.world().resource::<PhysicsState>().unwrap();
        assert!(p.geom_totals_valid);
        assert_eq!(p.cached_world_vertices, 4);
        assert_eq!(p.cached_world_triangles, 2);
        assert_eq!(p.cached_world_points, 8);
    }

    // Tick 1 completes the initial post-build `world_swapped` component validation pass.
    run.step(InputState::default()).unwrap();

    // Active ticks with unrelated mutations on ticks 2..=6 (forcing full reconcile loop)
    // followed by clean active ticks: must execute 0 validate_shape calls and 0 QuickHulls!
    geometry::reset_validate_shape_calls();
    convex::reset_convex_hull_calls();
    reconcile::reset_reconcile_counters();
    for _ in 0..10 {
        run.step(InputState::default()).unwrap();
    }
    assert_eq!(
        geometry::validate_shape_calls(),
        0,
        "unchanged complex colliders must perform 0 validate_shape calls on steady ticks"
    );
    assert_eq!(
        convex::convex_hull_calls(),
        0,
        "unchanged convex/compound colliders must perform 0 QuickHulls on steady ticks"
    );
    let (full_calls, fast_skips) = reconcile::reconcile_counters();
    let (inc_calls, inc_bodies) = reconcile::incremental_reconcile_counters();
    assert_eq!(
        full_calls, 0,
        "single-body edits on ticks 2..=6 should use O(k) incremental reconcile, not full scan"
    );
    assert!(
        inc_calls >= 5 && inc_bodies >= 5,
        "edits on ticks 2..=6 should exercise O(k) incremental reconcile (got inc_calls={inc_calls}, inc_bodies={inc_bodies})"
    );
    assert!(
        fast_skips >= 4,
        "ticks after edits stop should hit O(1) dirty-driven reconcile skip"
    );

    // Steady-state sleeping/idle ticks: 0 validate_shape, 0 QuickHulls, 0 full reconciles.
    run.advance(180, InputState::default()).unwrap();
    geometry::reset_validate_shape_calls();
    convex::reset_convex_hull_calls();
    reconcile::reset_reconcile_counters();
    for _ in 0..20 {
        run.step(InputState::default()).unwrap();
    }
    assert_eq!(geometry::validate_shape_calls(), 0);
    assert_eq!(convex::convex_hull_calls(), 0);
    assert_eq!(reconcile::reconcile_counters(), (0, 20));

    // Invalid edits to each complex collider type must be caught immediately.
    // 1. Coplanar ConvexCollider
    {
        let res = run.edited_candidate(|w| {
            w.get_mut::<ConvexCollider>(CONVEX_ID).unwrap().vertices =
                vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1., 1., 0.]];
            Ok(())
        });
        assert!(res.is_err(), "coplanar convex edit must be rejected");
    }
    // 2. Degenerate CompoundCollider hull part
    {
        let res = run.edited_candidate(|w| {
            w.get_mut::<CompoundCollider>(COMPOUND_ID).unwrap().parts[0].shape =
                ConvexShape3d::Hull {
                    vertices: vec![[0., 0., 0.], [0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
                };
            Ok(())
        });
        assert!(
            res.is_err(),
            "duplicate-point compound edit must be rejected"
        );
    }
    // 3. Zero-area TriMeshCollider triangle
    {
        let res = run.edited_candidate(|w| {
            w.get_mut::<TriMeshCollider>(TRIMESH_ID).unwrap().triangles[0] = [0, 0, 1];
            Ok(())
        });
        assert!(res.is_err(), "degenerate trimesh edit must be rejected");
    }
    // 4. Out-of-bounds Terrain height
    {
        let res = run.edited_candidate(|w| {
            w.get_mut::<engine_core::Terrain>(TERRAIN_ID)
                .unwrap()
                .0
                .heights[0] = 200_000.;
            Ok(())
        });
        assert!(res.is_err(), "out-of-range terrain edit must be rejected");
    }
    // 5. Valid ConvexCollider edit rebuilds cleanly, updates budget totals, and
    // returns to 0 QuickHulls on subsequent ticks.
    geometry::reset_validate_shape_calls();
    convex::reset_convex_hull_calls();
    let mut updated = run
        .edited_candidate(|w| {
            w.insert(
                CONVEX_ID,
                ConvexCollider {
                    vertices: vec![
                        [0., 0., 0.],
                        [2., 0., 0.],
                        [0., 2., 0.],
                        [0., 0., 2.],
                        [0.5, 0.5, 0.5],
                    ],
                },
            )
        })
        .unwrap();
    assert!(
        convex::convex_hull_calls() > 0,
        "edited convex hull must re-run QuickHull validation & build"
    );
    {
        let p = updated.world().resource::<PhysicsState>().unwrap();
        assert_eq!(p.cached_world_points, 9);
        assert_eq!(p.cached_world_vertices, 4);
        assert_eq!(p.cached_world_triangles, 2);
    }
    // First step after `edited_candidate` closes its `clone_live` `world_swapped` pass.
    updated.step(InputState::default()).unwrap();
    geometry::reset_validate_shape_calls();
    convex::reset_convex_hull_calls();
    for _ in 0..10 {
        updated.step(InputState::default()).unwrap();
    }
    assert_eq!(geometry::validate_shape_calls(), 0);
    assert_eq!(convex::convex_hull_calls(), 0);

    // Unused variable silence guard for clone above
    let _ = complex_scene.entities.len();
}

#[test]
fn dirty_driven_reconcile_3d_matches_forced_full_reconcile_bit_exact() {
    const BOX_ID: &str = "10000000-0000-4000-8000-000000000021";
    const HULL_ID: &str = "10000000-0000-4000-8000-000000000022";

    let mut test_scene = scene();
    test_scene
        .entities
        .get_mut(BALL)
        .unwrap()
        .components
        .insert(
            PHYSICS_MATERIAL.into(),
            json!(PhysicsMaterial3d {
                friction: Some(0.6),
                restitution: Some(0.3),
                ..Default::default()
            }),
        );
    test_scene.entities.insert(
        BOX_ID.into(),
        EntityDef {
            label: "LockedBox".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [2., 4., 0.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "dynamic".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false
                    }),
                ),
                (
                    BODY_MOTION_SETTINGS.into(),
                    json!(BodyMotionSettings3d {
                        lock_translation: [true, false, false],
                        ..Default::default()
                    }),
                ),
            ]),
        },
    );
    test_scene.entities.insert(
        HULL_ID.into(),
        EntityDef {
            label: "StaticHull".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [-3., 0.5, 0.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "convex_hull".into(),
                        sensor: false
                    }),
                ),
                (
                    CONVEX_COLLIDER.into(),
                    json!(ConvexCollider {
                        vertices: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
                    }),
                ),
            ]),
        },
    );

    let make = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.build(test_scene.clone(), 42).unwrap()
    };

    reconcile::set_force_full_reconcile(false);
    let mut fast = make();
    reconcile::set_force_full_reconcile(true);
    let mut full = make();

    // Phase 1: Active free fall & bounce with zero external edits.
    reconcile::reset_reconcile_counters();
    for _ in 0..45 {
        reconcile::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        reconcile::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
    }
    let (full_count, fast_skip_count) = reconcile::reconcile_counters();
    assert_eq!(full_count, 45);
    assert_eq!(fast_skip_count, 45);
    assert_eq!(
        fast.snapshot().unwrap().state_hash,
        full.snapshot().unwrap().state_hash
    );
    assert_eq!(fast.checkpoint().unwrap(), full.checkpoint().unwrap());

    // Phase 2: External edit (velocity + PhysicsMaterial3d + collision exception).
    let apply_edit = |eng: &mut engine_core::Engine| {
        let ball_lt = eng.world().entity_lifetime(BALL).unwrap();
        let box_lt = eng.world().entity_lifetime(BOX_ID).unwrap();
        let next = eng
            .edited_candidate(|w| {
                w.get_mut::<RigidBody>(BALL).unwrap().velocity = [1.5, 4.0, 0.0];
                w.insert(
                    BALL,
                    PhysicsMaterial3d {
                        friction: Some(0.2),
                        restitution: Some(0.8),
                        ..Default::default()
                    },
                )?;
                collision_exceptions::add_collision_exception(w, &ball_lt, &box_lt)?;
                Ok(())
            })
            .unwrap();
        *eng = next;
    };
    reconcile::set_force_full_reconcile(false);
    apply_edit(&mut fast);
    reconcile::set_force_full_reconcile(true);
    apply_edit(&mut full);
    assert_eq!(fast.checkpoint().unwrap(), full.checkpoint().unwrap());

    // Phase 3: Step after external edit + fast_snapshot/fast_restore + full checkpoint restore.
    for _ in 0..30 {
        reconcile::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        reconcile::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
    }
    let fast_snap = fast.fast_snapshot().unwrap();
    let full_snap = full.fast_snapshot().unwrap();
    for _ in 0..10 {
        reconcile::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        reconcile::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
    }
    reconcile::set_force_full_reconcile(false);
    fast.fast_restore(&fast_snap).unwrap();
    reconcile::set_force_full_reconcile(true);
    full.fast_restore(&full_snap).unwrap();

    let cp = fast.checkpoint().unwrap();
    let cp_roundtrip: engine_core::Checkpoint =
        serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap();
    reconcile::set_force_full_reconcile(false);
    fast.restore(cp_roundtrip.clone()).unwrap();
    reconcile::set_force_full_reconcile(true);
    full.restore(cp_roundtrip).unwrap();

    for _ in 0..60 {
        reconcile::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        reconcile::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
    }
    reconcile::set_force_full_reconcile(false);
    assert_eq!(
        fast.snapshot().unwrap().state_hash,
        full.snapshot().unwrap().state_hash
    );
    assert_eq!(fast.checkpoint().unwrap(), full.checkpoint().unwrap());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn rapier3d_parallel_solver_bit_exact_1t_vs_2t_4t_8t_and_shared_pool() {
    use std::sync::Arc;

    let uuid = |group: u16, idx: usize| format!("e3d{group:01}0000-0000-4000-8000-{:012}", idx + 1);
    let mut entities = BTreeMap::new();

    // Floor and enclosure walls so all 128 dynamic bodies stay packed and colliding.
    let static_boxes: [([f32; 3], [f32; 3]); 5] = [
        ([0.0, -0.5, 0.0], [28.0, 1.0, 28.0]),
        ([-13.5, 5.0, 0.0], [1.0, 12.0, 28.0]),
        ([13.5, 5.0, 0.0], [1.0, 12.0, 28.0]),
        ([0.0, 5.0, -13.5], [28.0, 12.0, 1.0]),
        ([0.0, 5.0, 13.5], [28.0, 12.0, 1.0]),
    ];
    for (idx, (pos, scale)) in static_boxes.into_iter().enumerate() {
        entities.insert(
            uuid(0, idx),
            EntityDef {
                label: format!("Wall {idx}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: pos,
                            scale,
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "fixed".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
    }

    // 4 sensor trigger zones spanning the falling pile to exercise parallel intersection detection.
    for s in 0..4usize {
        let sx = if s % 2 == 0 { -3.0 } else { 3.0 };
        let sz = if s < 2 { -3.0 } else { 3.0 };
        entities.insert(
            uuid(1, s),
            EntityDef {
                label: format!("Sensor {s}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [sx, 2.2, sz],
                            scale: [5.5, 1.8, 5.5],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "fixed".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: true,
                        }),
                    ),
                ]),
            },
        );
    }

    // 128 colliding dynamic rigid bodies: dense multi-layer stacked grid + lateral velocities
    // so broad-phase BVH optimization, narrow-phase contact broadcast (>64 pairs), and the
    // staged colored solver all exercise multi-threaded paths heavily.
    const BODY_COUNT: usize = 128;
    let mut dynamic_ids = Vec::with_capacity(BODY_COUNT);
    for i in 0..BODY_COUNT {
        let id = uuid(2, i);
        let col = i % 4;
        let row = (i / 4) % 4;
        let layer = i / 16;
        let stagger_x = if layer % 2 == 0 { 0.0 } else { 0.17 };
        let stagger_z = if layer % 2 == 0 { 0.0 } else { -0.13 };
        let x = (col as f32 - 1.5) * 1.15 + stagger_x;
        let z = (row as f32 - 1.5) * 1.15 + stagger_z;
        let y = 0.65 + layer as f32 * 1.05;
        let shape = match i % 3 {
            0 => "box",
            1 => "sphere",
            _ => "capsule",
        };
        let scale = if shape == "capsule" {
            [0.7, 1.1, 0.7]
        } else {
            [0.85, 0.85, 0.85]
        };
        let vx = (((i * 7) % 11) as f32 - 5.0) * 0.25;
        let vz = (((i * 5) % 9) as f32 - 4.0) * 0.25;
        entities.insert(
            id.clone(),
            EntityDef {
                label: format!("Dyn {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [x, y, z],
                            scale,
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            mass: 0.8 + (i % 5) as f32 * 0.35,
                            friction: 0.4 + (i % 3) as f32 * 0.15,
                            restitution: 0.1 + (i % 4) as f32 * 0.08,
                            velocity: [vx, 0.0, vz],
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: shape.into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
        dynamic_ids.push(id);
    }

    // 16 impulse joints coupling pairs of dynamic bodies across varied joint kinds.
    for j in 0..16usize {
        let a_idx = j * 4;
        let b_idx = a_idx + 1;
        let kind = match j % 4 {
            0 => JointKind::Revolute,
            1 => JointKind::Spherical,
            2 => JointKind::Fixed,
            _ => JointKind::Prismatic,
        };
        entities.insert(
            uuid(3, j),
            EntityDef {
                label: format!("Joint {j}"),
                parent: None,
                components: BTreeMap::from([(
                    PHYSICS_JOINT.into(),
                    json!(PhysicsJoint {
                        kind,
                        body_a: dynamic_ids[a_idx].clone(),
                        body_b: dynamic_ids[b_idx].clone(),
                        local_frame_a: JointFrame {
                            translation: [0.55, 0.0, 0.0],
                            ..Default::default()
                        },
                        local_frame_b: JointFrame {
                            translation: [-0.55, 0.0, 0.0],
                            ..Default::default()
                        },
                        enabled: true,
                        contacts_enabled: false,
                        limits: if matches!(kind, JointKind::Revolute | JointKind::Prismatic) {
                            Some([-0.75, 0.75])
                        } else {
                            None
                        },
                        motor: None,
                        rope: None,
                        break_threshold: None,
                    }),
                )]),
            },
        );
    }

    let scene = Scene {
        schema_version: 1,
        id: "e3d00000-0000-4000-8000-000000000000".into(),
        label: "Rapier3D parallel determinism pile".into(),
        entities,
    };

    let build_with_threads = |threads: Option<usize>| -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let engine = builder.build(scene.clone(), 1337).unwrap();
        if let Some(n) = threads {
            let pool = crate::parallel::build_rapier_thread_pool(n).unwrap();
            engine
                .edited_candidate(|w| {
                    w.resource_mut::<PhysicsState>()
                        .unwrap()
                        .world
                        .set_thread_pool(Some(pool));
                    Ok(())
                })
                .unwrap()
        } else {
            engine
        }
    };

    type BodyPoseBits3d = ([u32; 3], [u32; 4], [u32; 3], [u32; 3]);
    let capture_pose_bits = |engine: &engine_core::Engine| -> Vec<BodyPoseBits3d> {
        let physics = engine.world().resource::<PhysicsState>().unwrap();
        dynamic_ids
            .iter()
            .map(|id| {
                let t = engine.world().get::<Transform>(id).unwrap();
                let rb = engine.world().get::<RigidBody>(id).unwrap();
                let body = &physics.world.bodies[physics.links[id].body];
                (
                    t.translation.map(f32::to_bits),
                    t.rotation.map(f32::to_bits),
                    rb.velocity.map(f32::to_bits),
                    body.angvel().to_array().map(f32::to_bits),
                )
            })
            .collect()
    };

    // Baseline: single-threaded Rapier pool (1T).
    let mut reference = build_with_threads(Some(1));
    let mut runners: Vec<(&str, engine_core::Engine)> = vec![
        ("2T", build_with_threads(Some(2))),
        ("4T", build_with_threads(Some(4))),
        ("8T", build_with_threads(Some(8))),
        ("default_shared", build_with_threads(None)),
    ];

    let mut saw_contacts = false;
    let mut saw_sensors = false;

    for checkpoint_step in 1..=6usize {
        reference.advance(20, InputState::default()).unwrap();
        let ref_hash = reference.snapshot().unwrap().state_hash;
        let ref_cp = reference.checkpoint().unwrap();
        let ref_poses = capture_pose_bits(&reference);
        {
            let physics = reference.world().resource::<PhysicsState>().unwrap();
            assert_eq!(physics.world.num_threads(), Some(1));
            saw_contacts |= !physics.contacts.is_empty();
            saw_sensors |= !physics.sensors.is_empty();
        }

        for (label, runner) in &mut runners {
            runner.advance(20, InputState::default()).unwrap();
            let tick = checkpoint_step * 20;
            let got_hash = runner.snapshot().unwrap().state_hash;
            assert_eq!(
                got_hash, ref_hash,
                "3D canonical state_hash diverged for {label} at tick {tick}"
            );
            assert_eq!(
                capture_pose_bits(runner),
                ref_poses,
                "3D body poses/velocities diverged for {label} at tick {tick}"
            );
            assert_eq!(
                runner.checkpoint().unwrap(),
                ref_cp,
                "3D full checkpoint (including Rapier solver bytes) diverged for {label} at tick {tick}"
            );
        }
    }

    assert!(
        saw_contacts,
        "3D determinism pile must produce active contacts"
    );
    assert!(
        saw_sensors,
        "3D determinism pile must trigger sensor intersections"
    );

    // Verify the default runner bound the process-wide bounded shared Rayon pool sized to
    // `worker_count()` and preserves that binding across checkpoint restore.
    let shared_pool = crate::parallel::shared_rapier_thread_pool();
    assert_eq!(
        shared_pool.current_num_threads(),
        crate::parallel::worker_count()
    );
    let (_, default_runner) = runners.last_mut().unwrap();
    {
        let physics = default_runner.world().resource::<PhysicsState>().unwrap();
        assert_eq!(
            physics.world.num_threads(),
            Some(crate::parallel::worker_count())
        );
        let bound = physics.world.thread_pool().expect("shared pool bound");
        assert!(Arc::ptr_eq(&bound, &shared_pool));
    }

    let cp = default_runner.checkpoint().unwrap();
    let mut restored = build_with_threads(None);
    restored
        .restore(serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap())
        .unwrap();
    reference.advance(20, InputState::default()).unwrap();
    default_runner.advance(20, InputState::default()).unwrap();
    restored.advance(20, InputState::default()).unwrap();
    assert_eq!(
        restored.snapshot().unwrap().state_hash,
        reference.snapshot().unwrap().state_hash
    );
    assert_eq!(
        restored.snapshot().unwrap().state_hash,
        default_runner.snapshot().unwrap().state_hash
    );
    let restored_pool = restored
        .world()
        .resource::<PhysicsState>()
        .unwrap()
        .world
        .thread_pool()
        .expect("restored world rebinds shared pool");
    assert!(Arc::ptr_eq(&restored_pool, &shared_pool));
}

#[test]
fn persistent_character_cache_with_moving_platforms_matches_cold_rebuild_bit_exact() {
    let mut entities = BTreeMap::new();
    // Static floor and pillars.
    entities.insert(
        "71000000-0000-4000-8000-000000000001".into(),
        EntityDef {
            label: "Floor".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0., -0.5, 0.],
                        scale: [40., 1., 40.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );
    // Moving rotating platform carrying characters.
    entities.insert(
        "71000000-0000-4000-8000-000000000002".into(),
        EntityDef {
            label: "RotatingPlatform".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0., 1.0, 0.],
                        scale: [8., 0.4, 8.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "kinematic".into(),
                        velocity: [1.2, 0.25, -0.4],
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
                (
                    CHARACTER_PLATFORM.into(),
                    json!(CharacterPlatform {
                        rotating: true,
                        tilting: false,
                        yaw_speed: 0.35,
                    }),
                ),
            ]),
        },
    );
    // 10 active characters (triggers parallel >= 8 path + platform carry + floor obstacles).
    for i in 0..10usize {
        let on_plat = i < 4;
        let pos = if on_plat {
            [(i as f32 - 1.5) * 1.4, 2.2, 0.0]
        } else {
            [((i - 4) as f32 - 2.5) * 1.8, 1.0, 6.0]
        };
        entities.insert(
            format!("71000000-0000-4000-8000-0000000001{i:02}"),
            EntityDef {
                label: format!("Char {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: pos,
                            scale: [0.8, 1.8, 0.8],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "kinematic".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "capsule".into(),
                            sensor: false,
                        }),
                    ),
                    (
                        CHARACTER_CONTROLLER.into(),
                        json!(CharacterController::default()),
                    ),
                    (
                        CHARACTER_MOTOR.into(),
                        json!(CharacterMotor {
                            desired_velocity: [if i % 2 == 0 { 1.5 } else { -1.2 }, 0.6],
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "71000000-0000-4000-9000-000000000000".into(),
        label: "3D Persistent CharacterQueryCache Moving Platform Parity".into(),
        entities,
    };
    let make = |force_cold: bool| {
        fn clear_cache(
            world: &mut EngineWorld,
            _: &engine_core::TickContext,
        ) -> Result<(), String> {
            if let Some(p) = world.resource_mut::<PhysicsState>() {
                p.invalidate_character_cache();
            }
            Ok(())
        }
        fn noop(_: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            Ok(())
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.char_cache_mode_3d")
                    .before("physics.step")
                    .writes(PHYSICS_STATE),
                if force_cold { clear_cache } else { noop },
            )
            .unwrap();
        builder.build(scene.clone(), 71).unwrap()
    };
    let mut warm = make(false);
    let mut cold = make(true);
    for tick in 0..40 {
        warm.step(InputState::default()).unwrap();
        cold.step(InputState::default()).unwrap();
        assert!(
            warm.world()
                .resource::<PhysicsState>()
                .unwrap()
                .character_cache
                .is_some()
        );
        assert_eq!(
            warm.state_hash().unwrap(),
            cold.state_hash().unwrap(),
            "3D persistent CharacterQueryCache diverged from cold rebuild at tick {tick}"
        );
    }
    assert_eq!(
        warm.checkpoint().unwrap().checksum,
        cold.checkpoint().unwrap().checksum
    );
}

#[test]
fn integer_event_handler_contacts_and_sensors_match_full_scan_and_serde_wire_format() {
    const FLOOR: &str = "72000000-0000-4000-8000-000000000001";
    const SENSOR: &str = "72000000-0000-4000-8000-000000000002";
    const DESPAWN_ME: &str = "72000000-0000-4000-8000-000000000003";
    const SPAWN_ME: &str = "72000000-0000-4000-8000-000000000099";

    let make_box =
        |pos: [f32; 3], scale: [f32; 3], kind: &str, sensor: bool, vel: [f32; 3]| EntityDef {
            label: "Box".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: pos,
                        scale,
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: kind.into(),
                        velocity: vel,
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor,
                    }),
                ),
            ]),
        };

    let mut entities = BTreeMap::from([
        (
            FLOOR.into(),
            make_box([0., -0.5, 0.], [30., 1., 30.], "fixed", false, [0.; 3]),
        ),
        (
            SENSOR.into(),
            make_box([0., 1.5, 0.], [5., 2., 5.], "fixed", true, [0.; 3]),
        ),
        (
            DESPAWN_ME.into(),
            make_box([-1.5, 0.55, 0.], [1., 1., 1.], "dynamic", false, [0.; 3]),
        ),
    ]);
    // Dense stack of 8 boxes + 2 active projectiles.
    for i in 0..8usize {
        let id = format!("72000000-0000-4000-8000-00000000001{i}");
        entities.insert(
            id,
            make_box(
                [0., 0.55 + i as f32 * 1.02, 0.],
                [1., 1., 1.],
                "dynamic",
                false,
                [0.; 3],
            ),
        );
    }
    entities.insert(
        "72000000-0000-4000-8000-000000000020".into(),
        make_box([6., 1.5, 0.], [1., 1., 1.], "dynamic", false, [-6., 0., 0.]),
    );

    let scene = Scene {
        schema_version: 1,
        id: "72000000-0000-4000-9000-000000000000".into(),
        label: "3D EventHandler vs Full Scan Contact Parity".into(),
        entities,
    };

    let make = |force_full_scan: bool| {
        fn force_scan(world: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            if let Some(p) = world.resource_mut::<PhysicsState>() {
                p.contacts_synced_live = false;
            }
            Ok(())
        }
        fn noop(_: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            Ok(())
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.contact_scan_mode_3d")
                    .before("physics.step")
                    .writes(PHYSICS_STATE),
                if force_full_scan { force_scan } else { noop },
            )
            .unwrap();
        builder.build(scene.clone(), 72).unwrap()
    };

    let mut event_driven = make(false);
    let mut full_scan = make(true);
    let mut saw_started = false;
    let mut saw_ended = false;
    let mut saw_sensor_enter = false;
    let mut saw_sensor_exit = false;

    for tick in 0..100u32 {
        if tick == 45 {
            let mutate = |w: &mut EngineWorld| {
                w.despawn(DESPAWN_ME)?;
                w.spawn_batch(BTreeMap::from([(
                    SPAWN_ME.into(),
                    make_box([0., 3.5, 0.], [1., 1., 1.], "dynamic", false, [0., -2., 0.]),
                )]))
            };
            event_driven = event_driven.edited_candidate(mutate).unwrap();
            full_scan = full_scan.edited_candidate(mutate).unwrap();
        }
        event_driven.step(InputState::default()).unwrap();
        full_scan.step(InputState::default()).unwrap();
        let ev_a = event_driven.world().events();
        let ev_b = full_scan.world().events();
        assert_eq!(
            ev_a, ev_b,
            "3D contact/sensor events diverged at tick {tick}"
        );
        for ev in ev_a {
            saw_started |= ev.kind == "collision.started";
            saw_ended |= ev.kind == "collision.ended";
            saw_sensor_enter |= ev.kind == "sensor.entered";
            saw_sensor_exit |= ev.kind == "sensor.exited";
        }
        let pa = event_driven.world().resource::<PhysicsState>().unwrap();
        let pb = full_scan.world().resource::<PhysicsState>().unwrap();
        assert_eq!(
            pa.contacts, pb.contacts,
            "3D contacts diverged at tick {tick}"
        );
        assert_eq!(pa.sensors, pb.sensors, "3D sensors diverged at tick {tick}");
        assert_eq!(
            event_driven.state_hash().unwrap(),
            full_scan.state_hash().unwrap(),
            "3D state_hash diverged at tick {tick}"
        );
    }
    assert!(
        saw_started && saw_ended,
        "expected both collision.started and collision.ended"
    );
    assert!(saw_sensor_enter, "expected sensor.entered");
    let _ = saw_sensor_exit;

    // Verify wire JSON format matches BTreeSet<(String, String)> identically and rejects tampering.
    let cp_a = event_driven.checkpoint().unwrap();
    let cp_b = full_scan.checkpoint().unwrap();
    assert_eq!(cp_a, cp_b);
    let contacts_json = &cp_a.resources[PHYSICS_STATE]["contacts"];
    let decoded: std::collections::BTreeSet<(String, String)> =
        serde_json::from_value(contacts_json.clone()).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), *contacts_json);
    assert!(!decoded.is_empty());

    // Tampered unordered pair in checkpoint JSON must fail restore atomically.
    let mut bad_cp = cp_a.clone();
    bad_cp.resources.get_mut(PHYSICS_STATE).unwrap()["contacts"] = json!([[SPAWN_ME, FLOOR]]);
    bad_cp.checksum = engine_core::canonical_hash(&(
        bad_cp.format,
        &bad_cp.engine,
        &bad_cp.catalog_hash,
        &bad_cp.scene_revision,
        bad_cp.tick,
        bad_cp.seed,
        &bad_cp.scene,
        &bad_cp.resources,
        &bad_cp.events,
    ))
    .unwrap();
    assert!(event_driven.restore(bad_cp).is_err());
}

#[test]
fn wave5a_joints_character_motion_character_cache_and_pair_filter_stay_warm_and_bit_exact() {
    const FLOOR: &str = "75a00000-0000-4000-8000-000000000001";
    const ANCHOR: &str = "75a00000-0000-4000-8000-000000000002";
    const BOB: &str = "75a00000-0000-4000-8000-000000000003";
    const JOINT: &str = "75a00000-0000-4000-8000-000000000004";
    const CHAR: &str = "75a00000-0000-4000-8000-000000000005";
    const DYN_BOX: &str = "75a00000-0000-4000-8000-000000000006";
    const EXC_BOX: &str = "75a00000-0000-4000-8000-000000000007";

    let mut entities = BTreeMap::new();
    entities.insert(
        FLOOR.into(),
        EntityDef {
            label: "floor".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [0., -0.5, 0.],
                        scale: [40., 1., 40.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );
    entities.insert(
        ANCHOR.into(),
        EntityDef {
            label: "anchor".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [5., 4., 0.],
                        scale: [0.5, 0.5, 0.5],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );
    entities.insert(
        BOB.into(),
        EntityDef {
            label: "bob".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [6., 3., 0.],
                        scale: [0.6, 0.6, 0.6],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "dynamic".into(),
                        mass: 1.,
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );
    entities.insert(
        JOINT.into(),
        EntityDef {
            label: "joint".into(),
            parent: None,
            components: BTreeMap::from([(
                PHYSICS_JOINT.into(),
                json!({
                    "kind": "revolute",
                    "body_a": ANCHOR,
                    "body_b": BOB,
                    "local_frame_a": {"translation": [0., 0., 0.], "rotation": [0., 0., 0., 1.]},
                    "local_frame_b": {"translation": [-1., 1., 0.], "rotation": [0., 0., 0., 1.]},
                    "enabled": true,
                    "contacts_enabled": false
                }),
            )]),
        },
    );
    entities.insert(
        CHAR.into(),
        EntityDef {
            label: "char".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [0., 1.0, 0.],
                        scale: [0.8, 1.8, 0.8],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "kinematic".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "capsule".into(),
                        sensor: false,
                    }),
                ),
                (
                    CHARACTER_CONTROLLER.into(),
                    json!(CharacterController::default()),
                ),
                (CHARACTER_MOTOR.into(), json!(CharacterMotor::default())),
                (CHARACTER_MOTION.into(), json!(CharacterMotion::default())),
            ]),
        },
    );
    entities.insert(
        DYN_BOX.into(),
        EntityDef {
            label: "dyn_box".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [-4., 1.5, 0.],
                        scale: [1., 1., 1.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "dynamic".into(),
                        mass: 1.,
                        velocity: [1.5, 0., 0.],
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );
    entities.insert(
        EXC_BOX.into(),
        EntityDef {
            label: "exc_box".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [-2.5, 1.5, 0.],
                        scale: [1., 1., 1.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "dynamic".into(),
                        mass: 1.,
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );

    let scene = Scene {
        schema_version: 1,
        id: "75a00000-0000-4000-9000-000000000000".into(),
        label: "Wave 5A 3D Warm Caches & Parity".into(),
        entities,
    };

    let make = |force_cold: bool| {
        fn submit_motion(
            world: &mut EngineWorld,
            ctx: &engine_core::TickContext,
        ) -> Result<(), String> {
            submit_character_motion(
                world,
                CHAR,
                CharacterMotionRequest {
                    tick: ctx.tick,
                    displacement: [0.05, 0., 0.02],
                    delta_yaw: 0.01,
                },
            )?;
            // Also nudge the dynamic box's authored velocity on tick 5 to exercise
            // non-structural `updates` reconciliation without destroying CharacterQueryCache.
            if ctx.tick == 5 {
                world.get_mut::<RigidBody>(DYN_BOX).unwrap().velocity[0] = 2.0;
            }
            Ok(())
        }
        fn force_invalidation(
            world: &mut EngineWorld,
            _: &engine_core::TickContext,
        ) -> Result<(), String> {
            if let Some(p) = world.resource_mut::<PhysicsState>() {
                p.invalidate_live_validation();
                p.contacts_synced_live = false;
                p.invalidate_character_cache();
                p.invalidate_pair_filter();
            }
            Ok(())
        }
        fn noop(_: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            Ok(())
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.submit_char_motion_3d")
                    .before("physics.step")
                    .writes(CHARACTER_MOTION)
                    .writes(RIGID_BODY),
                submit_motion,
            )
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.force_cold_3d")
                    .before("physics.step")
                    .writes(PHYSICS_STATE),
                if force_cold { force_invalidation } else { noop },
            )
            .unwrap();
        builder.build(scene.clone(), 51).unwrap()
    };

    let mut warm = make(false);
    let mut cold = make(true);

    // Add a collision exception between DYN_BOX and EXC_BOX so PairFilter is non-empty.
    let add_exc = |w: &mut EngineWorld| {
        let a = w.entity_lifetime(DYN_BOX).unwrap();
        let b = w.entity_lifetime(EXC_BOX).unwrap();
        add_collision_exception(w, &a, &b).map(|_| ())
    };
    warm = warm.edited_candidate(add_exc).unwrap();
    cold = cold.edited_candidate(add_exc).unwrap();

    // Observe `live_validate_armed` right after `physics.step` completes (before
    // `Engine::step` consumes the one-shot arm during post-tick resource validation)
    // and verify steady-state warmth from tick 3 onward.
    let mut prev_filter_ptr: Option<*const crate::collision_exceptions::PairFilter> = None;
    for tick in 0..20u32 {
        warm.step(InputState::default()).unwrap();
        cold.step(InputState::default()).unwrap();

        assert_eq!(
            warm.state_hash().unwrap(),
            cold.state_hash().unwrap(),
            "3D warm vs cold state_hash diverged at tick {tick}"
        );
        assert_eq!(
            warm.checkpoint().unwrap(),
            cold.checkpoint().unwrap(),
            "3D warm vs cold checkpoint diverged at tick {tick}"
        );

        let p = warm.world().resource::<PhysicsState>().unwrap();
        if tick >= 2 {
            assert!(
                p.full_validated_once
                    .load(std::sync::atomic::Ordering::Relaxed),
                "full_validated_once was unexpectedly cleared at tick {tick}"
            );
            assert!(
                p.contacts_synced_live,
                "contacts_synced_live was unexpectedly cleared at tick {tick}"
            );
            assert!(
                p.character_cache.is_some(),
                "CharacterQueryCache was unexpectedly destroyed at tick {tick}"
            );
            let filter_arc = p
                .cached_pair_filter
                .as_ref()
                .expect("PairFilter should be cached");
            let ptr = std::sync::Arc::as_ptr(filter_arc);
            if let Some(prev) = prev_filter_ptr {
                assert_eq!(
                    ptr, prev,
                    "PairFilter was unexpectedly rebuilt on steady-state tick {tick}"
                );
            }
            prev_filter_ptr = Some(ptr);
        }
    }

    // Verify `live_validate_armed` is armed inside a system immediately after `physics.step`.
    thread_local! {
        static ARMED_3D: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    ARMED_3D.with(|c| c.set(false));
    fn check_armed_3d(w: &mut EngineWorld, ctx: &engine_core::TickContext) -> Result<(), String> {
        if ctx.tick >= 3 {
            let p = w.resource::<PhysicsState>().unwrap();
            ARMED_3D.with(|c| {
                c.set(
                    p.live_validate_armed
                        .load(std::sync::atomic::Ordering::Relaxed),
                )
            });
        }
        Ok(())
    }
    let mut obs_builder = EngineBuilder::new();
    obs_builder.add_plugin(PhysicsPlugin).unwrap();
    obs_builder
        .add_system(
            SystemDescriptor::new("test.submit_obs_3d")
                .before("physics.step")
                .writes(CHARACTER_MOTION),
            |w, ctx| {
                submit_character_motion(
                    w,
                    CHAR,
                    CharacterMotionRequest {
                        tick: ctx.tick,
                        displacement: [0.05, 0., 0.],
                        delta_yaw: 0.,
                    },
                )
            },
        )
        .unwrap();
    obs_builder
        .add_system(
            SystemDescriptor::new("test.check_armed_3d").after("physics.step"),
            check_armed_3d,
        )
        .unwrap();
    let mut obs_engine = obs_builder.build(scene, 51).unwrap();
    obs_engine.advance(6, InputState::default()).unwrap();
    assert!(
        ARMED_3D.with(std::cell::Cell::get),
        "live_validate_armed must remain true after physics.step in steady-state world with joints + CharacterMotion"
    );
}

#[test]
fn physics3d_epoch_skip_and_bounded_dirty_handle_reconcile_1000_bodies_bit_exact() {
    #[derive(engine_core::Component, Clone, Debug, Default, Serialize, Deserialize)]
    struct NonPhysMarker(u64);
    const MARKER: &str = "test.non_phys_marker3d@1";

    fn body_id(i: usize) -> String {
        format!("b3d00000-0000-4000-8000-{i:012}")
    }
    let mut entities = BTreeMap::new();
    for i in 0..1000usize {
        let col = (i % 40) as f32 * 3.0;
        let row = (i / 40) as f32 * 3.0;
        let is_dynamic = i < 10;
        entities.insert(
            body_id(i),
            EntityDef {
                label: format!("Body3d {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [col, if is_dynamic { 4.0 } else { 0.0 }, row],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: if is_dynamic { "dynamic" } else { "fixed" }.into(),
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER.into(), json!({"shape": "box", "sensor": false})),
                    (MARKER.into(), json!(NonPhysMarker(i as u64))),
                ]),
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "b3d00000-0000-4000-8000-ffffffffffff".into(),
        label: "Physics3D 1000-body epoch + dirty-handle reconcile".into(),
        entities,
    };

    let build = || {
        let mut b = EngineBuilder::new();
        b.register_component::<NonPhysMarker>(MARKER, json!({}), |_| Ok(()))
            .unwrap();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("test.driver3d").before("physics.step"),
            |world, ctx| {
                match ctx.tick {
                    // Phase A (ticks 1..=5): mutate non-physics components every tick -> O(1) skip!
                    1..=5 => {
                        for i in 0..50usize {
                            world.get_mut::<NonPhysMarker>(&body_id(i)).unwrap().0 += 1;
                        }
                    }
                    // Phase B (tick 6): mutate exactly 3 physics bodies out of 1,000 -> O(k=3) incremental!
                    6 => {
                        world.get_mut::<Transform>(&body_id(0)).unwrap().translation[1] += 1.5;
                        world.get_mut::<RigidBody>(&body_id(1)).unwrap().velocity =
                            [2.0, 0.5, -1.0];
                        world
                            .get_mut::<Transform>(&body_id(500))
                            .unwrap()
                            .translation[0] += 0.25;
                    }
                    // Phase C (tick 7): mutate >512 bodies -> dirty-log overflow falls back to full reconcile!
                    7 => {
                        for i in 0..600usize {
                            world.get_mut::<Transform>(&body_id(i)).unwrap().translation[2] += 0.01;
                        }
                    }
                    // Phase D (tick 8): back to steady state -> O(1) skip again!
                    8 => {
                        world.get_mut::<NonPhysMarker>(&body_id(0)).unwrap().0 += 7;
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .unwrap();
        b.build(scene.clone(), 91).unwrap()
    };

    let mut fast = build();
    let mut full = build();

    // Tick 0: warmup.
    reconcile::set_force_full_reconcile(false);
    fast.step(InputState::default()).unwrap();
    reconcile::set_force_full_reconcile(true);
    full.step(InputState::default()).unwrap();
    assert_eq!(fast.state_hash().unwrap(), full.state_hash().unwrap());

    // Phase A (ticks 1..=5): non-physics mutations must trigger O(1) fast-skip every tick.
    reconcile::reset_reconcile_counters();
    for tick in 1..=5 {
        reconcile::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        reconcile::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
        assert_eq!(
            fast.state_hash().unwrap(),
            full.state_hash().unwrap(),
            "phase A mismatch at tick {tick}"
        );
    }
    let (full_calls, skip_calls) = reconcile::reconcile_counters();
    let (inc_calls, inc_bodies) = reconcile::incremental_reconcile_counters();
    assert_eq!(full_calls, 5, "only forced-full reference should run full");
    assert_eq!(skip_calls, 5, "all 5 non-physics ticks must O(1) skip");
    assert_eq!((inc_calls, inc_bodies), (0, 0));

    // Phase B (tick 6): mutating 3 bodies in 1,000-body world reconciles ONLY those 3 bodies.
    reconcile::reset_reconcile_counters();
    reconcile::set_force_full_reconcile(false);
    fast.step(InputState::default()).unwrap();
    let (fast_full_b, fast_skip_b) = reconcile::reconcile_counters();
    let (inc_calls_b, inc_bodies_b) = reconcile::incremental_reconcile_counters();
    assert_eq!(fast_full_b, 0, "3-body edit must not fall back to full");
    assert_eq!(fast_skip_b, 0);
    assert_eq!(inc_calls_b, 1, "must take O(k) incremental reconcile path");
    assert_eq!(inc_bodies_b, 3, "must reconcile ONLY the 3 dirty bodies");

    reconcile::set_force_full_reconcile(true);
    full.step(InputState::default()).unwrap();
    assert_eq!(
        fast.state_hash().unwrap(),
        full.state_hash().unwrap(),
        "O(k) incremental 3D reconcile must be bit-exact vs full"
    );

    // Phase C (tick 7): >512 dirty handles overflow falls back cleanly to full reconcile.
    reconcile::reset_reconcile_counters();
    reconcile::set_force_full_reconcile(false);
    fast.step(InputState::default()).unwrap();
    let (fast_full_c, _) = reconcile::reconcile_counters();
    let (inc_calls_c, _) = reconcile::incremental_reconcile_counters();
    assert_eq!(fast_full_c, 1, "overflow must fall back to full reconcile");
    assert_eq!(inc_calls_c, 0);

    reconcile::set_force_full_reconcile(true);
    full.step(InputState::default()).unwrap();
    assert_eq!(fast.state_hash().unwrap(), full.state_hash().unwrap());

    // Phase D (tick 8): back to O(1) skip after overflow recovery.
    reconcile::reset_reconcile_counters();
    reconcile::set_force_full_reconcile(false);
    fast.step(InputState::default()).unwrap();
    let (fast_full_d, fast_skip_d) = reconcile::reconcile_counters();
    assert_eq!((fast_full_d, fast_skip_d), (0, 1));
    reconcile::set_force_full_reconcile(true);
    full.step(InputState::default()).unwrap();
    reconcile::set_force_full_reconcile(false);

    assert_eq!(fast.state_hash().unwrap(), full.state_hash().unwrap());
    assert_eq!(fast.checkpoint().unwrap(), full.checkpoint().unwrap());
}
