#[path = "../examples/support/layers.rs"]
mod fixture;
use engine_core::{InputState, Transform};
use engine_features::*;
use engine_runtime::session::{SessionOperation, SessionPhase, WorldSession};
use fixture::*;
use serde_json::json;
#[test]
fn physical_composition_retention_and_save_continuation() {
    run().unwrap();
}
#[test]
fn preparation_is_atomic_and_stale_candidate_is_rejected() {
    let mut session = WorldSession::from_builder(bundle(), 1, builder().unwrap()).unwrap();
    let before = session.snapshot().unwrap();
    let ticket = session.prepare_layers(request(true), 0).unwrap();
    assert_eq!(ticket.kind, SessionOperation::Layers);
    let candidate = session.take_prepared(ticket.epoch).unwrap();
    assert_eq!(session.snapshot().unwrap(), before);
    assert!(session.step(InputState::default()).is_err());
    session.cancel(ticket.epoch).unwrap();
    assert!(session.activate(candidate).is_err());
    assert_eq!(session.snapshot().unwrap(), before);
    let mut invalid = request(true);
    invalid.load.insert(OTHER.into());
    assert!(
        session
            .prepare_layers(invalid, session.status().epoch)
            .is_err()
    );
    assert_eq!(session.snapshot().unwrap(), before);
}
#[test]
fn streaming_hysteresis_and_loaded_restore() {
    let mut source = bundle();
    source
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(SCENE_LAYERS)
        .unwrap()["layers"][LAYER]["region"] =
        json!({"min":[-1,-1,-1],"max":[1,1,1],"load_margin":0,"unload_margin":2});
    let mut session = WorldSession::from_builder(source.clone(), 2, builder().unwrap()).unwrap();
    session.step(InputState::default()).unwrap();
    assert_eq!(session.status().phase, SessionPhase::Prepared);
    session.activate_pending().unwrap();
    for _ in 0..3 {
        session
            .step(InputState {
                actions: [("focus".into(), 1.)].into(),
                messages: Vec::new(),
            })
            .unwrap();
    }
    assert_eq!(session.status().phase, SessionPhase::Active);
    let save = session.save_game("loaded").unwrap();
    let restored = WorldSession::from_builder_save(source, save, builder().unwrap()).unwrap();
    assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
    session
        .step(InputState {
            actions: [("focus".into(), 1.)].into(),
            messages: Vec::new(),
        })
        .unwrap();
    assert_eq!(session.status().phase, SessionPhase::Prepared);
    session.activate_pending().unwrap();
    assert!(session.loaded_layers().is_empty());
    assert!(
        session
            .active()
            .engine()
            .world()
            .contains(&layer_entity_id(LAYER, LOCAL))
    );
    assert!(
        !session
            .active()
            .engine()
            .world()
            .contains(&layer_entity_id(LAYER, FLOOR))
    );
}
#[test]
fn initial_layers_and_local_namespace_are_explicit() {
    let mut source = bundle();
    source
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(SCENE_LAYERS)
        .unwrap()["layers"][LAYER]["initially_loaded"] = json!(true);
    let session = WorldSession::from_builder(source, 3, builder().unwrap()).unwrap();
    assert!(session.loaded_layers().contains(LAYER));
    assert!(!session.active().engine().world().contains(FLOOR));
    let id = layer_entity_id(LAYER, FLOOR);
    assert!(session.active().engine().world().contains(&id));
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<SceneOrigin>(&id)
            .unwrap()
            .local,
        FLOOR
    );
}
#[test]
fn persistent_uuid_collision_rejects_destination_without_source_changes() {
    let mut source = bundle();
    source.scenes.get_mut(OTHER).unwrap().entities.insert(
        FOCUS.into(),
        entity(
            "Unrelated destination",
            json!({"engine.transform3d@1":Transform::default()}),
        ),
    );
    let mut session = WorldSession::from_builder(source, 4, builder().unwrap()).unwrap();
    let before = session.snapshot().unwrap();
    assert!(session.prepare_transition(OUT, 0).is_err());
    assert_eq!(session.snapshot().unwrap(), before);
}
#[test]
fn layer_sources_cannot_also_be_transition_destinations_or_forge_origin() {
    let mut source = bundle();
    source
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(WORLD)
        .unwrap()["transitions"][OUT]["to"] = json!(LAYER);
    assert!(WorldSession::from_builder(source, 4, builder().unwrap()).is_err());
    let mut source = bundle();
    source
        .scenes
        .get_mut(LAYER)
        .unwrap()
        .entities
        .get_mut(FLOOR)
        .unwrap()
        .components
        .insert(SCENE_ORIGIN.into(), json!({"scene":LAYER,"local":FLOOR}));
    assert!(WorldSession::from_builder(source, 4, builder().unwrap()).is_err());
}

#[test]
fn additive_2d_solver_membership_is_reconciled_without_a_tick() {
    const SPRITE: &str = "7f000000-0000-4000-8000-000000000021";
    let mut source = bundle();
    source.scenes.get_mut(LAYER).unwrap().entities.insert(
        SPRITE.into(),
        entity(
            "Planar body",
            json!({
                "engine.transform3d@1":Transform::default(),
                "engine.rigid_body2d@1":engine_physics2d::RigidBody2d::default(),
                "engine.collider2d@1":engine_physics2d::Collider2d::default()
            }),
        ),
    );
    let mut session = WorldSession::from_builder(source, 9, builder().unwrap()).unwrap();
    session.step(InputState::default()).unwrap();
    let before = session.snapshot().unwrap();
    session
        .prepare_layers(request(true), session.status().epoch)
        .unwrap();
    assert_eq!(session.snapshot().unwrap(), before);
    session.activate_pending().unwrap();
    assert_eq!(session.session_tick(), 1);
    assert_eq!(session.active().engine().tick(), 1);
    assert!(
        session
            .active()
            .engine()
            .world()
            .contains(&layer_entity_id(LAYER, SPRITE))
    );
    session.active().try_checkpoint().unwrap();
    session
        .prepare_layers(request(false), session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    session.active().try_checkpoint().unwrap();
    assert!(
        !session
            .active()
            .engine()
            .world()
            .contains(&layer_entity_id(LAYER, SPRITE))
    );
}

#[test]
fn returning_persistent_groups_do_not_resurrect_deleted_children() {
    const CHILD: &str = "7f000000-0000-4000-8000-000000000022";
    const BASE_CHILD: &str = "7f000000-0000-4000-8000-000000000023";
    let mut source = bundle();
    for (scene, root, child) in [(LAYER, LOCAL, CHILD), (BASE, FOCUS, BASE_CHILD)] {
        let mut definition = entity(
            "Disposable child",
            json!({"engine.transform3d@1":Transform::default()}),
        );
        definition.parent = Some(root.into());
        source
            .scenes
            .get_mut(scene)
            .unwrap()
            .entities
            .insert(child.into(), definition);
    }
    let mut factory = builder().unwrap();
    factory
        .register_action("delete_children", "Delete persistent child state", 0., 1.)
        .unwrap();
    factory
        .add_system(
            engine_core::SystemDescriptor::new("layers.delete_children"),
            |world, tick| {
                if tick.input.action("delete_children") > 0. {
                    for id in [layer_entity_id(LAYER, CHILD), BASE_CHILD.into()] {
                        world.despawn(&id)?;
                    }
                }
                Ok(())
            },
        )
        .unwrap();
    let mut session = WorldSession::from_builder(source, 11, factory).unwrap();
    session.prepare_layers(request(true), 0).unwrap();
    session.activate_pending().unwrap();
    session
        .step(InputState {
            actions: [("delete_children".into(), 1.)].into(),
            messages: Vec::new(),
        })
        .unwrap();
    session
        .prepare_layers(request(false), session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    session
        .prepare_layers(request(true), session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    assert!(
        !session
            .active()
            .engine()
            .world()
            .contains(&layer_entity_id(LAYER, CHILD))
    );
    for edge in [OUT, BACK] {
        session
            .prepare_transition(edge, session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
    }
    assert!(!session.active().engine().world().contains(BASE_CHILD));
    assert!(
        !session
            .active()
            .engine()
            .world()
            .contains(&layer_entity_id(LAYER, CHILD))
    );
}

#[path = "../../engine_physics/examples/support/navigation_advanced.rs"]
mod advanced_navigation;
#[test]
fn dormant_navigation_layers_admit_into_the_default_world_factory_at_a_nonzero_tick() {
    let mut source = bundle();
    source.scenes.get_mut(LAYER).unwrap().entities = advanced_navigation::scene(false).entities;
    let mut session = WorldSession::new(source, 12).unwrap();
    for _ in 0..4 {
        session.step(InputState::default()).unwrap();
    }
    session
        .prepare_layers(request(true), session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    let id = layer_entity_id(LAYER, advanced_navigation::ACTOR);
    let state = session
        .active()
        .engine()
        .world()
        .get::<engine_physics::NavigationAgentState>(&id)
        .unwrap();
    assert_eq!(state.admitted_tick, 4);
    assert!(state.route.is_none());
    for _ in 0..180 {
        session.step(InputState::default()).unwrap();
    }
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<engine_physics::NavigationAgentState>(&id)
            .unwrap()
            .status,
        engine_physics::NavigationStatus::Arrived
    );
    session.save_game("loaded navigation").unwrap();
}

#[test]
fn prefetch_includes_eligible_unloaded_layers_without_composition() {
    let mut session = WorldSession::from_builder(bundle(), 1, builder().unwrap()).unwrap();
    let before = session.snapshot().unwrap();
    let plan = session.preload_plan().unwrap();
    assert!(plan.scenes.contains(LAYER));
    assert_eq!(session.snapshot().unwrap(), before);
    assert!(session.loaded_layers().is_empty());
    let ticket = session.prepare_layers(request(true), 0).unwrap();
    session.activate_pending().unwrap();
    assert!(!session.preload_plan().unwrap().scenes.contains(LAYER));
    assert!(ticket.epoch < session.status().epoch);
}

#[test]
fn layer_changes_validate_the_source_before_capture_and_retain_policy() {
    use engine_core::{ForcedValidation, SystemDescriptor, ValidationPolicy};
    let policy = ValidationPolicy::Periodic { every: 30 };
    let cases = [
        ("requested", policy),
        ("requested", ValidationPolicy::Full),
        ("streamed", policy),
        ("streamed", ValidationPolicy::Full),
        ("host", policy),
        ("valid", policy),
    ];
    let mut faults = std::collections::BTreeMap::new();
    for (mode, selected) in cases {
        let mut source = bundle();
        if mode == "streamed" {
            source
                .scenes
                .get_mut(BASE)
                .unwrap()
                .entities
                .get_mut(META)
                .unwrap()
                .components
                .get_mut(SCENE_LAYERS)
                .unwrap()["layers"][LAYER]["region"] =
                json!({"min":[-1,-1,-1],"max":[1,1,1],"load_margin":0,"unload_margin":2});
        }
        let mut factory = builder().unwrap();
        if mode == "requested" {
            factory
                .add_system(SystemDescriptor::new("test.load"), |world, _| {
                    request_scene_layers(world, request(true))
                })
                .unwrap();
        }
        if mode != "valid" {
            factory.add_restore_validator(|world| {
                if world.contains(BODY)
                    && world.get::<Transform>(FOCUS).unwrap().translation[0] > 0.
                {
                    return Err("focus incompatible with body".into());
                }
                Ok(())
            });
        }
        let mut session = WorldSession::from_builder(source, 1, factory).unwrap();
        session.set_validation_policy(selected).unwrap();
        let mut now = 0.;
        let (step, profile) = session.step_profiled(
            InputState {
                actions: [("focus".into(), 0.5)].into(),
                ..Default::default()
            },
            &mut || {
                now += 1.;
                now
            },
        );
        if mode == "valid" {
            step.unwrap();
            for load in [true, false] {
                let ticket = session
                    .prepare_layers(request(load), session.status().epoch)
                    .unwrap();
                let candidate = session.take_prepared(ticket.epoch).unwrap();
                assert_eq!(candidate.simulation().engine().validation_policy(), policy);
                session.activate(candidate).unwrap();
                assert_eq!(session.active().engine().validation_policy(), policy);
                assert_eq!(session.loaded_layers().contains(LAYER), load);
                session.step(InputState::default()).unwrap();
            }
            continue;
        }
        let error = if mode == "host" {
            step.unwrap();
            session
                .prepare_layers(request(true), session.status().epoch)
                .unwrap_err()
        } else {
            step.unwrap_err()
        };
        assert!(
            error.message.contains("focus incompatible"),
            "{mode}: {error}"
        );
        if mode != "host" {
            assert_eq!((session.session_tick(), profile.session_after), (0, 0));
            let fault = (error.code.clone(), error.details.clone());
            if let Some(other) = faults.insert(mode, fault.clone()) {
                assert_eq!(other, fault, "{mode}");
            }
        }
        let receipt = session.active().engine().validation_receipt();
        if selected == policy {
            assert_eq!(receipt.last_reason, ForcedValidation::Admission);
        }
        assert_eq!((receipt.full_steps, receipt.partial_steps), (1, 0));
        let status = session.status();
        assert_eq!(status.phase, SessionPhase::Failed);
        assert!(status.pending.is_none());
        assert!(session.take_prepared(status.epoch).is_err());
        assert!(session.cancel(status.epoch).is_err());
        assert!(session.save_game("bad").is_err());
    }
}

#[test]
fn network_authority_resets_offline_world_policy() {
    let mut factory = builder().unwrap();
    factory
        .add_plugin(engine_runtime::network::NetworkPlugin)
        .unwrap();
    let mut world = WorldSession::from_builder(bundle(), 1, factory).unwrap();
    world
        .set_validation_policy(engine_core::ValidationPolicy::Periodic { every: 30 })
        .unwrap();
    world.step(InputState::default()).unwrap();
    let server = engine_runtime::network::NetworkServer::from_world(
        world,
        "test-session".into(),
        [("peer".into(), "a".repeat(40))].into(),
    )
    .unwrap();
    assert_eq!(
        server.simulation().engine().validation_policy(),
        engine_core::ValidationPolicy::Full
    );
}
