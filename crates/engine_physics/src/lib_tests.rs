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
