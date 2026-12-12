#[path = "../examples/support/navigation_advanced.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::*;
use engine_physics::*;
use fixture::*;
use serde_json::json;
#[test]
fn jump_and_drop_links_move_only_through_physics_and_resume_midair_exactly() {
    run(false).unwrap();
    run(true).unwrap();
}
#[test]
fn dynamic_obstacle_closures_replan_after_motion_without_editing_mesh() {
    run_obstacles().unwrap();
    triangle_preparation().unwrap();
}
#[test]
fn walking_only_agents_reject_gap_routes_and_disabled_links() {
    for mutation in ["walking", "disabled"] {
        let mut source = scene(false);
        if mutation == "walking" {
            source
                .entities
                .get_mut(ACTOR)
                .unwrap()
                .components
                .get_mut(NAV_AGENT)
                .unwrap()["traversal"] = json!(false);
        } else {
            source
                .entities
                .get_mut(MESH)
                .unwrap()
                .components
                .get_mut(NAVIGATION_MESH)
                .unwrap()["links"][LINK]["enabled"] = json!(false);
        }
        let mut engine = builder().unwrap().build(source, 1).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine
                .world()
                .get::<NavigationAgentState>(ACTOR)
                .unwrap()
                .status,
            NavigationStatus::Unreachable
        );
    }
}

#[test]
fn bounded_local_avoidance_passes_head_on_without_leaving_corridor_and_replays_exactly() {
    run_crowd().unwrap();
}

#[test]
fn traversal_requires_direction_capability_and_clearance() {
    let source = scene(false);
    let mesh: NavigationMesh =
        serde_json::from_value(source.entities[MESH].components[NAVIGATION_MESH].clone()).unwrap();
    let bake = bake_navigation(&mesh).unwrap();
    let mut query = NavigationRouteRequest {
        start: [-2., 0., 0.],
        goal: [3., 0., 0.],
        profile: NavigationQueryProfile {
            radius: 0.42,
            height: 1.84,
            max_slope_degrees: 45.,
        },
        max_projection_distance: 0.1,
        max_visited: MAX_NAVIGATION_VISITED,
        excluded_regions: Default::default(),
        excluded_links: Default::default(),
        traversal: Some(NavigationTraversalCapabilities {
            speed: 3.,
            jump_speed: 7.,
            gravity: 20.,
            max_drop: 10.,
        }),
    };
    let accepted = route_navigation(&bake, &query).unwrap();
    assert_eq!(accepted.status, NavigationRouteStatus::Found);
    assert_eq!(
        accepted.traversals.values().collect::<Vec<_>>(),
        vec![&LINK.to_string()]
    );
    std::mem::swap(&mut query.start, &mut query.goal);
    assert_eq!(
        route_navigation(&bake, &query).unwrap().status,
        NavigationRouteStatus::Disconnected
    );
    std::mem::swap(&mut query.start, &mut query.goal);
    query.traversal.as_mut().unwrap().speed = 0.1;
    assert_eq!(
        route_navigation(&bake, &query).unwrap().status,
        NavigationRouteStatus::Disconnected
    );
    query.traversal.as_mut().unwrap().speed = 3.;
    query.excluded_links.insert(LINK.into());
    assert_eq!(
        route_navigation(&bake, &query).unwrap().status,
        NavigationRouteStatus::Disconnected
    );
    query.excluded_links.clear();
    query.excluded_links.insert(OBSTACLE.into());
    assert!(route_navigation(&bake, &query).is_err());
}

#[test]
fn resigned_traversal_phase_corruption_is_rejected_atomically() {
    let mut engine = builder().unwrap().build(scene(false), 1).unwrap();
    for _ in 0..120 {
        engine.step(InputState::default()).unwrap();
        if engine
            .world()
            .get::<NavigationAgentState>(ACTOR)
            .unwrap()
            .traversal
            .is_some()
        {
            break;
        }
    }
    let original = engine.checkpoint().unwrap();
    let state = &original.scene.entities[ACTOR].components[NAVIGATION_AGENT_STATE];
    assert!(state["traversal"].is_object());
    for (pointer, value) in [
        ("/traversal/timeout_ticks", json!(1)),
        ("/traversal/link", json!(OBSTACLE)),
        ("/sample/jump", json!(false)),
    ] {
        let mut invalid = original.clone();
        *invalid
            .scene
            .entities
            .get_mut(ACTOR)
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT_STATE)
            .unwrap()
            .pointer_mut(pointer)
            .unwrap() = value;
        invalid.checksum = engine_core::canonical_hash(&(
            invalid.format,
            &invalid.engine,
            &invalid.catalog_hash,
            &invalid.scene_revision,
            invalid.tick,
            invalid.seed,
            &invalid.scene,
            &invalid.resources,
            &invalid.events,
        ))
        .unwrap();
        assert!(engine.restore(invalid).is_err(), "Accepted {pointer}");
        assert_eq!(engine.checkpoint().unwrap(), original);
    }
}

#[test]
fn carving_routes_around_obstacles_and_restores_pending_edits() {
    run_carving().unwrap();
}

#[test]
fn physical_carriers_board_ride_leave_and_resume_exactly() {
    run_carrier(false).unwrap();
}
#[test]
fn carrier_obstruction_blocks_navigation_without_pushing_through_ceiling() {
    run_carrier(true).unwrap();
}
#[test]
fn horizontal_carrier_carries_exactly_once_and_docks() {
    run_carrier_case(false, true).unwrap();
}
#[test]
fn carrier_velocity_edits_reconcile_without_advancing_and_restore_exactly() {
    run_carrier_velocity_edit().unwrap();
}

#[test]
fn borrowed_carrier_checks_require_the_registered_mesh_type() {
    // A project can install physics without the feature types and supply
    // a wire-compatible component at the same name. It cannot lend &NavigationMesh.
    #[derive(engine_core::Component, Clone, serde::Deserialize, serde::Serialize)]
    #[serde(transparent)]
    struct WrappedMesh(NavigationMesh);

    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(PhysicsTypesPlugin).unwrap();
    builder
        .register_component::<WrappedMesh>(NAVIGATION_MESH, json!({}), |value| {
            validate_navigation_mesh(&value.0)
        })
        .unwrap()
        .enable_runtime_component_validation::<WrappedMesh>(NAVIGATION_MESH, |value| {
            validate_navigation_mesh(&value.0).is_ok()
        })
        .unwrap();
    let mut source = scene(false);
    source.entities.retain(|id, _| id == MESH);
    let engine = builder.build(source, 1).unwrap();
    let result = engine.edited_candidate(|world| {
        let mesh = world.get_mut::<WrappedMesh>(MESH).unwrap();
        mesh.0.links.get_mut(LINK).unwrap().kind = NavigationLinkKind::Ride;
        let materialized = world
            .scene()?
            .validate_with_registry(world.model_registry());
        assert!(materialized.iter().any(|d| d.code == "navigation_carriers"));
        Ok(())
    });
    let error = result
        .err()
        .expect("live validation accepted an unbound ride");
    assert!(error.contains("Ride links require explicit physical carrier bindings"));
}

#[test]
fn live_mesh_still_rejects_unbound_ride_links_and_retains_wire_failures() {
    let builder = builder().unwrap();
    let registry = builder.model_registry();
    let mut present = std::collections::BTreeSet::from([NAVIGATION_MESH, NAV_AGENT]);
    assert!(
        registry
            .runtime_validation_components(&present)
            .contains(NAVIGATION_MESH)
    );
    present.insert(NAVIGATION_CARRIERS);
    assert!(
        !registry
            .runtime_validation_components(&present)
            .contains(NAVIGATION_MESH)
    );

    let engine = builder.build(scene(false), 1).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let error = engine
        .edited_candidate(|world| {
            world
                .get_mut::<NavigationMesh>(MESH)
                .unwrap()
                .links
                .get_mut(LINK)
                .unwrap()
                .kind = NavigationLinkKind::Ride;
            let materialized = world
                .scene()?
                .validate_with_registry(world.model_registry());
            assert!(
                materialized
                    .iter()
                    .any(|error| error.code == "navigation_carriers")
            );
            assert_eq!(
                world.validate().unwrap_err(),
                serde_json::to_string(&materialized).unwrap()
            );
            Ok(())
        })
        .err()
        .expect("unbound ride must fail");
    assert!(error.contains("Ride links require explicit physical carrier bindings"));

    for value in [f32::NAN, -f32::INFINITY, 9_007_199_254_740_992.0_f32] {
        let error = engine.edited_candidate(|world| {
            world
                .get_mut::<NavigationMesh>(MESH)
                .unwrap()
                .links
                .get_mut(LINK)
                .unwrap()
                .extra_cost = value;
            // Non-finite values become null during serde projection, while
            // oversized numbers fail the wire check before model validation.
            let expected = match world.scene() {
                Ok(scene) => {
                    serde_json::to_string(&scene.validate_with_registry(world.model_registry()))
                        .unwrap()
                }
                Err(error) => error,
            };
            assert_eq!(world.validate().unwrap_err(), expected);
            Ok(())
        });
        assert!(error.is_err());
    }
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
}
