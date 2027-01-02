#[path = "../examples/support/navigation_demo.rs"]
mod demo;
use engine_core::{Engine, InputState, SystemDescriptor};
use engine_physics::{
    NAVIGATION_AGENT_STATE, NavigationAgent, NavigationAgentState, NavigationStatus,
};
use std::panic::{AssertUnwindSafe, catch_unwind};

fn state(engine: &Engine) -> &NavigationAgentState {
    engine
        .world()
        .get::<NavigationAgentState>(demo::ACTOR)
        .unwrap()
}
fn sign(checkpoint: &mut engine_core::Checkpoint) {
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
fn detour_segments_are_followed_without_cutting_through_wall() {
    for parented in [false, true] {
        let mut engine = demo::builder()
            .unwrap()
            .build(demo::scene(parented, false, demo::GOAL), 53)
            .unwrap();
        let mut crossed_north = false;
        for _ in 0..350 {
            let result = engine.step(InputState::default());
            assert!(
                result.is_ok(),
                "parented={parented}, tick={}, error={result:?}, state={:?}, foot={:?}",
                engine.world().tick(),
                state(&engine),
                engine_physics::navigation_agent_foot(engine.world(), demo::ACTOR)
            );
            let foot = engine_physics::navigation_agent_foot(engine.world(), demo::ACTOR).unwrap();
            assert!(
                !(foot[0].abs() < 0.85 && foot[2].abs() < 2.2),
                "Crossed the wall: {foot:?}"
            );
            crossed_north |= foot[2] < -3.0;
        }
        assert!(crossed_north);
        assert_eq!(state(&engine).status, NavigationStatus::Arrived);
        assert_eq!(state(&engine).route.as_ref().unwrap().waypoints.len(), 4);
        let foot = engine_physics::navigation_agent_foot(engine.world(), demo::ACTOR).unwrap();
        assert!((foot[0] - 3.).hypot(foot[2]) <= 0.11);
    }
}

#[test]
fn disconnected_query_and_physics_blockage_are_distinct_terminal_outcomes() {
    let mut island = demo::builder()
        .unwrap()
        .build(demo::scene(false, false, demo::ISLAND), 53)
        .unwrap();
    island.advance(20, InputState::default()).unwrap();
    assert_eq!(state(&island).status, NavigationStatus::Unreachable);
    assert_eq!(
        state(&island).route.as_ref().unwrap().status,
        engine_features::NavigationRouteStatus::Disconnected
    );
    assert_eq!(
        state(&island)
            .last_motion
            .as_ref()
            .unwrap()
            .requested_displacement,
        [0.; 3]
    );
    let mut blocked = demo::builder()
        .unwrap()
        .build(demo::scene(false, true, demo::GOAL), 53)
        .unwrap();
    blocked.advance(350, InputState::default()).unwrap();
    assert_eq!(state(&blocked).status, NavigationStatus::Blocked);
    assert_eq!(
        state(&blocked).route.as_ref().unwrap().status,
        engine_features::NavigationRouteStatus::Found
    );
    assert_eq!(state(&blocked).replan_count, 2);
    assert_eq!(state(&blocked).blocked_ticks, 8);
    assert!(state(&blocked).reason.contains("Physics"));
}

#[test]
fn pending_goal_and_each_restored_physics_tick_remain_exact() {
    let mut engine = demo::builder()
        .unwrap()
        .build(demo::scene(true, false, demo::GOAL), 53)
        .unwrap();
    engine.advance(50, InputState::default()).unwrap();
    assert_eq!(state(&engine).status, NavigationStatus::Following);
    engine.step(demo::input(0., 1.)).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<NavigationAgent>(demo::ACTOR)
            .unwrap()
            .destination,
        Some(demo::ISLAND)
    );
    assert_eq!(
        state(&engine).settings.as_ref().unwrap().destination,
        Some(demo::GOAL)
    );
    let checkpoint = engine.checkpoint().unwrap();
    let mut expected = Vec::new();
    for _ in 0..60 {
        engine.step(InputState::default()).unwrap();
        expected.push((engine.snapshot().unwrap(), engine.checkpoint().unwrap()));
    }
    let bytes = serde_json::to_string(&checkpoint).unwrap();
    engine
        .restore(serde_json::from_str(&bytes).unwrap())
        .unwrap();
    for (snapshot, checkpoint) in expected {
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.snapshot().unwrap(), snapshot);
        assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    }
    assert_eq!(state(&engine).status, NavigationStatus::Unreachable);
}

#[test]
fn resigned_route_receipt_and_sample_tampering_reject_without_replacing_owner() {
    let mut engine = demo::builder()
        .unwrap()
        .build(demo::scene(false, false, demo::GOAL), 53)
        .unwrap();
    engine.advance(40, InputState::default()).unwrap();
    let before = engine.snapshot().unwrap();
    let original = engine.checkpoint().unwrap();
    for pointer in [
        "/route/waypoints/1/0",
        "/last_motion/requested_displacement/0",
        "/sample/start/0",
    ] {
        let mut invalid = original.clone();
        let field = invalid
            .scene
            .entities
            .get_mut(demo::ACTOR)
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT_STATE)
            .unwrap()
            .pointer_mut(pointer)
            .unwrap();
        *field = serde_json::json!(field.as_f64().unwrap() + 0.25);
        sign(&mut invalid);
        assert!(engine.restore(invalid).is_err(), "Accepted {pointer}");
        assert_eq!(engine.snapshot().unwrap(), before);
        assert_eq!(engine.checkpoint().unwrap(), original);
    }
}

#[test]
fn malformed_live_route_is_quarantined_without_panicking() {
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.corrupt_route").before("navigation.follow"),
            |world, context| {
                if context.tick == 1 {
                    world
                        .get_mut::<NavigationAgentState>(demo::ACTOR)
                        .unwrap()
                        .route
                        .as_mut()
                        .unwrap()
                        .waypoints
                        .clear();
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder
        .build(demo::scene(false, false, demo::GOAL), 53)
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let result = catch_unwind(AssertUnwindSafe(|| engine.step(InputState::default())));
    assert!(result.is_ok(), "Malformed live route panicked");
    assert!(result.unwrap().is_err());
}

#[test]
fn missing_post_sweep_settings_is_quarantined_without_panicking() {
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.corrupt_settings")
                .after("physics.step")
                .before("navigation.complete"),
            |world, _| {
                world
                    .get_mut::<NavigationAgentState>(demo::ACTOR)
                    .unwrap()
                    .settings = None;
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder
        .build(demo::scene(false, false, demo::GOAL), 53)
        .unwrap();
    let result = catch_unwind(AssertUnwindSafe(|| engine.step(InputState::default())));
    assert!(result.is_ok(), "Missing live settings panicked");
    assert!(result.unwrap().is_err());
}

#[test]
fn small_goal_changes_are_throttled_but_not_ignored_forever() {
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.small_goal").before("navigation.follow"),
            |world, context| {
                if context.tick == 10 {
                    world
                        .get_mut::<NavigationAgent>(demo::ACTOR)
                        .unwrap()
                        .destination = Some([-2.84, 0., 0.]);
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder
        .build(demo::scene(false, false, [-2.92, 0., 0.]), 53)
        .unwrap();
    engine.advance(10, InputState::default()).unwrap();
    assert_eq!(state(&engine).status, NavigationStatus::Arrived);
    engine.advance(20, InputState::default()).unwrap();
    assert!(state(&engine).planned_tick >= 10);
    assert_eq!(
        state(&engine).route.as_ref().unwrap().request.goal,
        [-2.84, 0., 0.]
    );
    let foot = engine_physics::navigation_agent_foot(engine.world(), demo::ACTOR).unwrap();
    assert!((foot[0] + 2.84).abs() <= 0.101);
}

#[test]
fn tightening_arrival_radius_resumes_travel_to_the_same_destination() {
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.tighten_arrival").before("navigation.follow"),
            |world, context| {
                if context.tick == 10 {
                    world
                        .get_mut::<NavigationAgent>(demo::ACTOR)
                        .unwrap()
                        .arrival_radius = 0.02;
                }
                Ok(())
            },
        )
        .unwrap();
    let goal = [-2.92, 0., 0.];
    let mut engine = builder.build(demo::scene(false, false, goal), 53).unwrap();
    engine.advance(10, InputState::default()).unwrap();
    assert_eq!(state(&engine).status, NavigationStatus::Arrived);
    engine.step(InputState::default()).unwrap();
    assert_eq!(state(&engine).status, NavigationStatus::Following);
    assert_eq!(state(&engine).planned_tick, 10);
    engine.advance(20, InputState::default()).unwrap();
    assert_eq!(state(&engine).status, NavigationStatus::Arrived);
    let foot = engine_physics::navigation_agent_foot(engine.world(), demo::ACTOR).unwrap();
    assert!((foot[0] - goal[0]).abs() <= 0.021);
}

#[test]
fn changed_blockage_policy_releases_terminal_state_and_can_reach_an_opened_route() {
    for change_retries in [false, true] {
        let mut builder = demo::builder().unwrap();
        builder
            .register_action("fixture.retries", "Select retry-count policy edit", 0., 1.)
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("fixture.retry_policy").before("navigation.follow"),
                |world, context| {
                    if context.tick == 350 {
                        let agent = world.get_mut::<NavigationAgent>(demo::ACTOR).unwrap();
                        if context.input.action("fixture.retries") > 0. {
                            agent.max_replans = 4;
                        } else {
                            agent.blocked_ticks = 16;
                        }
                    }
                    if context.tick == 351 {
                        world
                            .get_mut::<engine_core::Transform>(demo::BARRIER)
                            .unwrap()
                            .translation[1] = 12.;
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut engine = builder
            .build(demo::scene(false, true, demo::GOAL), 53)
            .unwrap();
        engine.advance(350, InputState::default()).unwrap();
        assert_eq!(state(&engine).status, NavigationStatus::Blocked);
        engine
            .step(InputState {
                actions: std::collections::BTreeMap::from([(
                    "fixture.retries".into(),
                    if change_retries { 1. } else { 0. },
                )]),
                messages: Vec::new(),
            })
            .unwrap();
        assert_eq!(state(&engine).status, NavigationStatus::Following);
        assert_eq!(state(&engine).planned_tick, 350);
        assert_eq!(state(&engine).replan_count, 0);
        engine.advance(350, InputState::default()).unwrap();
        assert_eq!(state(&engine).status, NavigationStatus::Arrived);
        let foot = engine_physics::navigation_agent_foot(engine.world(), demo::ACTOR).unwrap();
        assert!((foot[0] - demo::GOAL[0]).hypot(foot[2]) <= 0.11);
    }
}

#[test]
fn moving_an_arrived_body_outside_its_goal_replans_from_the_new_pose() {
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.displace_arrived").before("navigation.follow"),
            |world, context| {
                if context.tick == 10 {
                    world
                        .get_mut::<engine_core::Transform>(demo::ACTOR)
                        .unwrap()
                        .translation[0] = -4.;
                }
                Ok(())
            },
        )
        .unwrap();
    let goal = [-2.92, 0., 0.];
    let mut engine = builder.build(demo::scene(false, false, goal), 53).unwrap();
    engine.advance(10, InputState::default()).unwrap();
    assert_eq!(state(&engine).status, NavigationStatus::Arrived);
    engine.step(InputState::default()).unwrap();
    assert_eq!(state(&engine).status, NavigationStatus::Following);
    assert_eq!(state(&engine).planned_tick, 10);
    assert_eq!(state(&engine).route.as_ref().unwrap().request.start[0], -4.);
    engine.advance(40, InputState::default()).unwrap();
    assert_eq!(state(&engine).status, NavigationStatus::Arrived);
    let foot = engine_physics::navigation_agent_foot(engine.world(), demo::ACTOR).unwrap();
    assert!((foot[0] - goal[0]).abs() <= 0.101);
}

#[test]
fn checked_systems_read_an_agent_foot_with_every_declaration() {
    use engine_core::system_access::ENTITIES;
    let reads = [
        "engine.transform3d@1",
        engine_physics::RIGID_BODY,
        engine_physics::PHYSICS_STATE,
        ENTITIES,
    ];
    let step = |reads: &[&str]| {
        let mut system = SystemDescriptor::new("game.checked").after("physics.step");
        for name in reads {
            system = system.reads(*name);
        }
        let mut builder = demo::builder().unwrap();
        builder
            .add_checked_system(system, |world, _| {
                let foot = engine_physics::navigation_agent_foot(world, demo::ACTOR)?;
                assert!(foot.iter().all(|value| value.is_finite()));
                Ok(())
            })
            .unwrap();
        let mut engine = builder
            .build(demo::scene(false, false, demo::GOAL), 53)
            .unwrap();
        engine.step(InputState::default()).map(|_| ())
    };
    step(&reads).unwrap();
    for name in reads {
        let others: Vec<_> = reads.into_iter().filter(|other| *other != name).collect();
        let error = step(&others).unwrap_err();
        assert!(
            error.contains(&format!("undeclared read of {name}")),
            "{error}"
        );
    }
}
