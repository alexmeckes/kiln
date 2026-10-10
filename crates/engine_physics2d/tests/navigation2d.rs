#[path = "../examples/support/navigation2d.rs"]
mod fixture;
use engine_core::{Checkpoint, InputState, SystemDescriptor, Transform};
use engine_features::{GRID_MAP, GridMap};
use engine_physics2d::*;
use fixture::*;
use serde_json::json;

fn resign(checkpoint: &mut Checkpoint) {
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
fn engine_scenarios_and_restored_continuation() {
    assert_eq!(
        run_conformance().unwrap()["trials"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}
#[test]
fn same_cell_arrival_waits_for_actual_motion_and_stops_without_a_second_tick() {
    let mut run = builder().unwrap().build(scene([1.7, 1.5]), 1).unwrap();
    assert!(
        inspect_navigation2d_request(run.world(), ACTOR)
            .unwrap()
            .pending
    );
    run.step(InputState::default()).unwrap();
    assert_eq!(state(&run).status, NavigationStatus2d::Following);
    run.advance(4, InputState::default()).unwrap();
    assert_eq!(state(&run).status, NavigationStatus2d::Arrived);
    let motor = run.world().get::<TopDownMotor2d>(ACTOR).unwrap();
    assert_eq!(motor.desired_velocity, [0.; 2]);
    let endpoint = motor.receipt.as_ref().unwrap().end_position;
    run.advance(20, InputState::default()).unwrap();
    assert_eq!(
        state(&run).last_motion.as_ref().unwrap().end_position,
        endpoint
    );
}
#[test]
fn cancellations_and_same_goal_retries_have_distinct_request_identity() {
    let mut run = builder().unwrap().build(scene([6.5, 4.5]), 1).unwrap();
    run.step(InputState::default()).unwrap();
    let first = run
        .edited_candidate(|world| move_navigation2d_to(world, ACTOR, [6.5, 4.5]).map(|_| ()))
        .unwrap();
    assert_eq!(
        inspect_navigation2d_request(first.world(), ACTOR)
            .unwrap()
            .revision,
        1
    );
    let mut cancelled = first
        .edited_candidate(|world| cancel_navigation2d(world, ACTOR).map(|_| ()))
        .unwrap();
    let before = cancelled.world().get::<Transform>(ACTOR).unwrap().clone();
    assert!(
        inspect_navigation2d_request(cancelled.world(), ACTOR)
            .unwrap()
            .pending
    );
    cancelled.step(InputState::default()).unwrap();
    assert_eq!(cancelled.world().get::<Transform>(ACTOR).unwrap(), &before);
    let observation = inspect_navigation2d_request(cancelled.world(), ACTOR).unwrap();
    assert_eq!(observation.revision, 2);
    assert_eq!(observation.kind, Some(NavigationRequestKind2d::Cancel));
    assert!(!observation.pending);
    let mut direct_goal = cancelled
        .edited_candidate(|world| {
            let mut agent = world.get::<NavigationAgent2d>(ACTOR).unwrap().clone();
            agent.destination = Some([1.7, 1.5]);
            world.insert(ACTOR, agent)
        })
        .unwrap();
    direct_goal.step(InputState::default()).unwrap();
    let direct = inspect_navigation2d_request(direct_goal.world(), ACTOR).unwrap();
    assert_eq!(direct.kind, Some(NavigationRequestKind2d::Cancel));
    assert_eq!(direct.revision, 2);
    assert_eq!(direct.destination, Some([1.7, 1.5]));
    assert!(!direct.pending);
    let mut moving = first;
    moving.step(InputState::default()).unwrap();
    let mut cleared = moving
        .edited_candidate(|world| {
            let mut agent = world.get::<NavigationAgent2d>(ACTOR).unwrap().clone();
            agent.destination = None;
            world.insert(ACTOR, agent)
        })
        .unwrap();
    cleared.step(InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation2d_request(cleared.world(), ACTOR)
            .unwrap()
            .kind,
        Some(NavigationRequestKind2d::MoveTo)
    );
    assert_eq!(
        inspect_navigation2d_request(cleared.world(), ACTOR)
            .unwrap()
            .revision,
        1
    );
}
#[test]
fn no_op_reconciliation_is_exact_and_changed_grid_invalidates_without_consuming_request() {
    let mut run = builder().unwrap().build(scene([6.5, 4.5]), 1).unwrap();
    run.advance(5, InputState::default()).unwrap();
    assert_eq!(
        run.edited_candidate(|_| Ok(()))
            .unwrap()
            .snapshot()
            .unwrap(),
        run.snapshot().unwrap()
    );
    let old = state(&run).clone();
    let changed = run
        .edited_candidate(|world| {
            let mut map = world.get::<GridMap>(GRID).unwrap().clone();
            map.costs[0] = 2;
            world.insert(GRID, map)
        })
        .unwrap();
    assert!(state(&changed).route.is_none());
    assert_eq!(state(&changed).sample, old.sample);
    assert_eq!(state(&changed).last_motion, old.last_motion);
    assert!(
        inspect_navigation2d_request(changed.world(), ACTOR)
            .unwrap()
            .pending
    );
}
#[test]
fn ownership_ledger_cleans_removed_components_and_explicit_release_allows_manual_control() {
    let mut run = builder().unwrap().build(scene([6.5, 4.5]), 1).unwrap();
    run.advance(5, InputState::default()).unwrap();
    let mut removed = run
        .edited_candidate(|world| {
            world.remove_component::<NavigationAgent2d>(ACTOR)?;
            world.remove_component::<NavigationAgentState2d>(ACTOR)?;
            world.remove_component::<TopDownController2d>(ACTOR)?;
            world.remove_component::<TopDownMotor2d>(ACTOR)?;
            Ok(())
        })
        .unwrap();
    let before = removed.world().get::<Transform>(ACTOR).unwrap().clone();
    removed.advance(10, InputState::default()).unwrap();
    assert_eq!(removed.world().get::<Transform>(ACTOR).unwrap(), &before);
    let mut released = run
        .edited_candidate(|world| {
            release_navigation2d(world, ACTOR)?;
            set_top_down_velocity(world, ACTOR, [-3., 0.])
        })
        .unwrap();
    released.step(InputState::default()).unwrap();
    assert!(
        released
            .world()
            .get::<TopDownMotor2d>(ACTOR)
            .unwrap()
            .receipt
            .as_ref()
            .unwrap()
            .applied_translation[0]
            < 0.
    );
}
#[test]
fn overwrite_with_identical_held_velocity_is_rejected_by_observed_mode() {
    let mut builder = builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.overwrite")
                .after("navigation2d.follow")
                .before("physics2d.step"),
            |world, _| {
                let intent = world.get::<TopDownMotor2d>(ACTOR).unwrap().desired_velocity;
                set_top_down_velocity(world, ACTOR, intent)
            },
        )
        .unwrap();
    let mut run = builder.build(scene([6.5, 4.5]), 1).unwrap();
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("authority changed")
    );
}
#[test]
fn invalid_capacity_clearance_authority_and_forged_route_are_rejected() {
    let mut source = scene([6.5, 4.5]);
    source
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut(NAVIGATION_AGENT2D)
        .unwrap()["excluded_cells"] =
        json!((0..257).map(|i| [i % 256, i / 256]).collect::<Vec<_>>());
    assert!(builder().unwrap().build(source, 1).is_err());
    let source = scene([6.5, 4.5]);
    let mut run = builder().unwrap().build(source, 1).unwrap();
    run.advance(5, InputState::default()).unwrap();
    let saved = run.checkpoint().unwrap();
    for mutation in ["route", "profile", "sample", "request", "ownership"] {
        let mut bad = saved.clone();
        let state = bad
            .scene
            .entities
            .get_mut(ACTOR)
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT_STATE2D)
            .unwrap();
        match mutation {
            "route" => state["route"]["route"]["waypoints"][1] = json!([7.5, 1.5]),
            "profile" => state["route"]["query"]["profile"]["radius"] = json!(0.001),
            "sample" => state["sample"]["velocity"] = json!([100., 0.]),
            "request" => state["request"]["sampled_revision"] = json!(10),
            "ownership" => {
                bad.resources.get_mut(NAVIGATION_OWNERSHIP2D).unwrap()["owners"] = json!([])
            }
            _ => unreachable!(),
        }
        resign(&mut bad);
        assert!(run.restore(bad).is_err(), "accepted {mutation}");
        assert_eq!(run.checkpoint().unwrap(), saved);
    }
    // The inherited grid kernel exempts its discrete start from exclusions; the
    // continuous adapter must still reject it with the actual circle footprint.
    let mut source = scene([6.5, 4.5]);
    source
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut(NAVIGATION_AGENT2D)
        .unwrap()["excluded_cells"] = json!([[1, 1]]);
    let mut run = builder().unwrap().build(source, 1).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(state(&run).reason, NavigationReason2d::StartBlocked);
}
#[test]
fn grid_frame_is_independent_of_owner_transform_and_parent_radius_is_authoritative() {
    let mut source = scene([6.5, 4.5]);
    source.entities.get_mut(GRID).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [100., 100., 0.],
            ..Default::default()
        }),
    );
    let mut run = builder().unwrap().build(source, 1).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(state(&run).status, NavigationStatus2d::Following);
    assert_eq!(state(&run).sample.as_ref().unwrap().profile.radius, 0.2);
    assert!(
        run.catalog()["components"][NAVIGATION_AGENT_STATE2D]
            .get("entity_references")
            .is_none()
    );
    assert_eq!(
        run.catalog()["components"][NAVIGATION_AGENT2D]["entity_references"],
        json!(["/grid"])
    );
    assert!(run.world().get::<GridMap>(GRID).is_some());
    assert_eq!(GRID_MAP, "engine.grid_map@1");
}

#[test]
fn live_pre_follow_source_profile_and_exclusion_edits_stop_until_replan_is_due() {
    fn change<const KIND: u8>(
        world: &mut engine_core::EngineWorld,
        context: &engine_core::TickContext,
    ) -> Result<(), String> {
        if context.tick != 5 {
            return Ok(());
        }
        match KIND {
            0 => {
                let mut map = world.get::<GridMap>(GRID).unwrap().clone();
                map.costs[0] = 2;
                world.insert(GRID, map)?;
            }
            1 => {
                let mut controller = world.get::<TopDownController2d>(ACTOR).unwrap().clone();
                controller.skin_width = 0.03;
                world.insert(ACTOR, controller)?;
            }
            2 => {
                let mut agent = world.get::<NavigationAgent2d>(ACTOR).unwrap().clone();
                agent.excluded_cells.insert([0, 0]);
                world.insert(ACTOR, agent)?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    type Edit = fn(&mut engine_core::EngineWorld, &engine_core::TickContext) -> Result<(), String>;
    let cases: [(&str, Edit); 3] = [
        ("source", change::<0>),
        ("profile", change::<1>),
        ("exclusions", change::<2>),
    ];
    for (changed, edit) in cases {
        let mut builder = builder().unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.change_source").before("navigation2d.follow"),
                edit,
            )
            .unwrap();
        let mut run = builder.build(scene([6.5, 4.5]), 1).unwrap();
        run.advance(5, InputState::default()).unwrap();
        let before = run.world().get::<Transform>(ACTOR).unwrap().clone();
        run.step(InputState::default()).unwrap();
        assert_eq!(
            run.world().get::<Transform>(ACTOR).unwrap(),
            &before,
            "{changed}"
        );
        assert!(state(&run).route.is_none(), "{changed}");
        assert!(
            inspect_navigation2d_request(run.world(), ACTOR)
                .unwrap()
                .pending,
            "{changed}"
        );
        assert_eq!(state(&run).planned_tick, Some(0));
        run.advance(55, InputState::default()).unwrap();
        assert_eq!(state(&run).replan_count, 1, "{changed}");
        assert_eq!(
            state(&run).status,
            NavigationStatus2d::Following,
            "{changed}"
        );
    }
}

#[test]
fn teleport_after_arrival_invalidates_the_outcome_and_restores_pending_continuation() {
    let source = scene([1.7, 1.5]);
    let mut run = builder().unwrap().build(source.clone(), 1).unwrap();
    run.advance(5, InputState::default()).unwrap();
    assert_eq!(state(&run).status, NavigationStatus2d::Arrived);
    let historical = state(&run).clone();
    assert_eq!(
        run.edited_candidate(|_| Ok(()))
            .unwrap()
            .snapshot()
            .unwrap(),
        run.snapshot().unwrap()
    );
    let mut teleported = run
        .edited_candidate(|world| {
            let mut transform = world.get::<Transform>(ACTOR).unwrap().clone();
            transform.translation = [1.5, 3.5, 2.];
            world.insert(ACTOR, transform)
        })
        .unwrap();
    assert_eq!(state(&teleported).status, NavigationStatus2d::Idle);
    assert_eq!(state(&teleported).sample, historical.sample);
    assert_eq!(state(&teleported).last_motion, historical.last_motion);
    assert!(
        inspect_navigation2d_request(teleported.world(), ACTOR)
            .unwrap()
            .pending
    );
    let mut restored = builder()
        .unwrap()
        .restore_checkpoint(source, teleported.checkpoint().unwrap())
        .unwrap();
    for _ in 0..120 {
        teleported.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(
            teleported.checkpoint().unwrap(),
            restored.checkpoint().unwrap()
        );
    }
    assert_eq!(state(&teleported).status, NavigationStatus2d::Arrived);
}

#[test]
fn arrived_rechecks_new_overlap_and_tighter_tolerance_without_false_completion() {
    let mut run = builder().unwrap().build(scene([1.7, 1.5]), 1).unwrap();
    run.advance(4, InputState::default()).unwrap();
    assert_eq!(state(&run).status, NavigationStatus2d::Arrived);
    let mut overlap = run
        .edited_candidate(|world| {
            let mut transform = world.get::<Transform>(WALL).unwrap().clone();
            transform.translation = world.get::<Transform>(ACTOR).unwrap().translation;
            world.insert(WALL, transform)
        })
        .unwrap();
    overlap.step(InputState::default()).unwrap();
    assert_eq!(state(&overlap).status, NavigationStatus2d::Blocked);
    assert_eq!(state(&overlap).reason, NavigationReason2d::InitialOverlap);
    let mut cleared = overlap
        .edited_candidate(|world| {
            world.despawn(WALL)?;
            Ok(())
        })
        .unwrap();
    cleared.step(InputState::default()).unwrap();
    assert_eq!(state(&cleared).status, NavigationStatus2d::Blocked);
    assert!(
        !state(&cleared)
            .last_motion
            .as_ref()
            .unwrap()
            .started_overlapping
    );

    let mut source = scene([1.9, 1.5]);
    source
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut(NAVIGATION_AGENT2D)
        .unwrap()["arrival_radius"] = json!(0.5);
    let mut loose = builder().unwrap().build(source, 1).unwrap();
    loose.step(InputState::default()).unwrap();
    assert_eq!(state(&loose).status, NavigationStatus2d::Arrived);
    let mut tight = loose
        .edited_candidate(|world| {
            let mut agent = world.get::<NavigationAgent2d>(ACTOR).unwrap().clone();
            agent.arrival_radius = 0.001;
            world.insert(ACTOR, agent)
        })
        .unwrap();
    assert!(
        inspect_navigation2d_request(tight.world(), ACTOR)
            .unwrap()
            .pending
    );
    tight.step(InputState::default()).unwrap();
    assert_ne!(state(&tight).status, NavigationStatus2d::Arrived);
}
#[test]
fn reenabling_is_a_fresh_planning_activation_even_with_zero_automatic_retries() {
    let mut source = scene([6.5, 4.5]);
    source
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut(NAVIGATION_AGENT2D)
        .unwrap()["max_replans"] = json!(0);
    let mut run = builder().unwrap().build(source, 1).unwrap();
    run.step(InputState::default()).unwrap();
    let mut paused = run
        .edited_candidate(|world| {
            let mut agent = world.get::<NavigationAgent2d>(ACTOR).unwrap().clone();
            agent.enabled = false;
            world.insert(ACTOR, agent)
        })
        .unwrap();
    paused.step(InputState::default()).unwrap();
    assert_eq!(state(&paused).status, NavigationStatus2d::Disabled);
    let mut resumed = paused
        .edited_candidate(|world| {
            let mut agent = world.get::<NavigationAgent2d>(ACTOR).unwrap().clone();
            agent.enabled = true;
            world.insert(ACTOR, agent)
        })
        .unwrap();
    resumed.step(InputState::default()).unwrap();
    assert_eq!(state(&resumed).status, NavigationStatus2d::Following);
    assert_eq!(state(&resumed).replan_count, 0);
}

#[test]
fn a_nearby_goal_across_a_grid_wall_cannot_arrive_before_the_final_route_leg() {
    let mut source = scene([1.125, 0.375]);
    let actor = &mut source.entities.get_mut(ACTOR).unwrap().components;
    actor.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([0.625, 0.375, 2.]);
    actor.get_mut("engine.transform3d@1").unwrap()["scale"] = json!([0.1, 0.1, 0.1]);
    actor.get_mut(TOP_DOWN_CONTROLLER2D).unwrap()["skin_width"] = json!(0.01);
    actor.get_mut(NAVIGATION_AGENT2D).unwrap()["arrival_radius"] = json!(0.75);
    source
        .entities
        .get_mut(GRID)
        .unwrap()
        .components
        .get_mut(engine_features::NAVIGATION_GRID2D)
        .unwrap()["cell_size"] = json!([0.25, 0.25]);
    source
        .entities
        .insert(WALL.into(), body([0.875, 0.5, 0.], [0.25, 1., 1.], false));
    let mut run = builder().unwrap().build(source, 1).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(state(&run).status, NavigationStatus2d::Following);
    assert!(
        state(&run).waypoint + 1
            < state(&run)
                .route
                .as_ref()
                .unwrap()
                .route
                .as_ref()
                .unwrap()
                .waypoints
                .len()
    );
    run.advance(80, InputState::default()).unwrap();
    assert_eq!(state(&run).status, NavigationStatus2d::Arrived);
}
