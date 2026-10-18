#[allow(dead_code)]
#[path = "../examples/support/platformer_navigation.rs"]
mod fixture;
use engine_core::InputState;
use engine_physics2d::*;
use fixture::*;
#[test]
fn physical_walk_jump_drop_and_elevator_restore_exactly() {
    conformance().unwrap();
}
#[test]
fn deterministic_routes_close_and_reopen_without_physical_authority() {
    let mut graph: PlatformerGraph2d = serde_json::from_value(
        scene(PlatformerLinkKind2d::Jump).entities[GRAPH].components[PLATFORMER_GRAPH2D].clone(),
    )
    .unwrap();
    assert_eq!(
        route_platformer2d(&graph, START, GOAL, 0.42, 1.84).unwrap(),
        Some(vec![LINK.into()])
    );
    graph.links.get_mut(LINK).unwrap().enabled = false;
    assert_eq!(
        route_platformer2d(&graph, START, GOAL, 0.42, 1.84).unwrap(),
        None
    );
    graph.links.get_mut(LINK).unwrap().enabled = true;
    assert_eq!(
        route_platformer2d(&graph, START, GOAL, 0.6, 2.).unwrap(),
        None
    );
    assert_eq!(
        route_platformer2d(&graph, START, START, 0.42, 1.84).unwrap(),
        Some(vec![])
    );
}
#[test]
fn pending_cancel_and_release_preserve_physics_and_clear_controls() {
    let source = scene(PlatformerLinkKind2d::Ride);
    let mut run = builder().unwrap().build(source.clone(), 17).unwrap();
    run.advance(8, InputState::default()).unwrap();
    let before = run.world().world_transform(PLAYER).unwrap();
    run = run
        .edited_candidate(|world| move_platformer2d_to(world, PLAYER, None).map(|_| ()))
        .unwrap();
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    let mut resumed = builder()
        .unwrap()
        .restore_checkpoint(source, checkpoint)
        .unwrap();
    for _ in 0..10 {
        run.step(InputState::default()).unwrap();
        resumed.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), resumed.checkpoint().unwrap());
    }
    assert_eq!(state(&run).cursor.phase, PlatformerPhase2d::Idle);
    assert_eq!(run.world().world_transform(PLAYER).unwrap(), before);
    run = run
        .edited_candidate(|world| release_platformer2d(world, PLAYER))
        .unwrap();
    assert!(run.world().get::<PlatformerAgent2d>(PLAYER).is_none());
    assert_eq!(
        run.world()
            .get::<CharacterMotor2d>(PLAYER)
            .unwrap()
            .desired_velocity,
        0.
    );
}

#[test]
fn changed_closures_retry_and_dormancy_rebase_preserve_exact_history() {
    let source = scene(PlatformerLinkKind2d::Ride);
    let mut run = builder().unwrap().build(source.clone(), 17).unwrap();
    run.advance(4, InputState::default()).unwrap();
    run = run
        .edited_candidate(|w| {
            w.get_mut::<PlatformerGraph2d>(GRAPH)
                .unwrap()
                .links
                .get_mut(LINK)
                .unwrap()
                .enabled = false;
            Ok(())
        })
        .unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(state(&run).cursor.phase, PlatformerPhase2d::Unreachable);
    run = run
        .edited_candidate(|w| {
            w.get_mut::<PlatformerGraph2d>(GRAPH)
                .unwrap()
                .links
                .get_mut(LINK)
                .unwrap()
                .enabled = true;
            Ok(())
        })
        .unwrap();
    run.step(InputState::default()).unwrap();
    assert_ne!(state(&run).cursor.phase, PlatformerPhase2d::Unreachable);
    let dormant = run.dormant_candidate(run.tick() + 40).unwrap();
    assert_eq!(state(&dormant).cursor, state(&run).cursor);
    assert_eq!(
        state(&dormant).sample.as_ref().unwrap().tick,
        state(&run).sample.as_ref().unwrap().tick + 40
    );
    let copy = builder()
        .unwrap()
        .restore_checkpoint(source, dormant.checkpoint().unwrap())
        .unwrap();
    assert_eq!(copy.checkpoint().unwrap(), dormant.checkpoint().unwrap());
}
#[test]
fn admission_rejects_bad_bindings_moving_stations_and_insufficient_clearance() {
    for case in 0..3 {
        let mut source = scene(PlatformerLinkKind2d::Ride);
        match case {
            0 => {
                source
                    .entities
                    .get_mut(GRAPH)
                    .unwrap()
                    .components
                    .get_mut(PLATFORMER_GRAPH2D)
                    .unwrap()["supports"][0] =
                    serde_json::json!("e4000000-0000-4000-8000-999999999999");
            }
            1 => {
                source
                    .entities
                    .get_mut(LEFT)
                    .unwrap()
                    .components
                    .get_mut(RIGID_BODY2D)
                    .unwrap()["kind"] = serde_json::json!("kinematic");
            }
            _ => {
                source
                    .entities
                    .get_mut(GRAPH)
                    .unwrap()
                    .components
                    .get_mut(PLATFORMER_GRAPH2D)
                    .unwrap()["nodes"][START]["x"] = serde_json::json!(0.49);
            }
        }
        assert!(builder().unwrap().build(source, 17).is_err());
    }
}
#[test]
fn altered_decisions_and_missing_ownership_are_rejected() {
    let mut run = builder()
        .unwrap()
        .build(scene(PlatformerLinkKind2d::Ride), 17)
        .unwrap();
    run.advance(20, InputState::default()).unwrap();
    assert!(
        run.edited_candidate(|w| {
            w.get_mut::<PlatformerState2d>(PLAYER)
                .unwrap()
                .sample
                .as_mut()
                .unwrap()
                .command
                .velocity += 1.;
            Ok(())
        })
        .is_err()
    );
    assert!(
        run.edited_candidate(|w| {
            w.remove_component::<PlatformerState2d>(PLAYER)?;
            Ok(())
        })
        .is_err()
    );
    let next = run
        .edited_candidate(|w| {
            w.remove_component::<PlatformerState2d>(PLAYER)?;
            w.remove_component::<PlatformerAgent2d>(PLAYER)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        next.world()
            .get::<CharacterMotor2d>(PLAYER)
            .unwrap()
            .desired_velocity,
        0.
    );
}
#[test]
fn link_timeout_is_terminal_until_a_new_request() {
    let mut source = scene(PlatformerLinkKind2d::Ride);
    source
        .entities
        .get_mut(GRAPH)
        .unwrap()
        .components
        .get_mut(PLATFORMER_GRAPH2D)
        .unwrap()["links"][LINK]["timeout_ticks"] = serde_json::json!(2);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    run.advance(12, InputState::default()).unwrap();
    assert_eq!(state(&run).cursor.phase, PlatformerPhase2d::Blocked);
    run = run
        .edited_candidate(|w| move_platformer2d_to(w, PLAYER, Some(GOAL.into())).map(|_| ()))
        .unwrap();
    run.step(InputState::default()).unwrap();
    assert_ne!(state(&run).cursor.phase, PlatformerPhase2d::Blocked);
}

#[test]
fn blocked_elevator_stops_routing_without_moving_through_ceiling() {
    let mut source = scene(PlatformerLinkKind2d::Ride);
    let mut ceiling = source.entities[LEFT].clone();
    ceiling.components.remove(CHARACTER_PLATFORM2D);
    ceiling.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        serde_json::json!([0., 2.5, 0.]);
    ceiling.components.get_mut("engine.transform3d@1").unwrap()["scale"] =
        serde_json::json!([1.5, 0.2, 1.]);
    source
        .entities
        .insert("e4000000-0000-4000-8000-000000000009".into(), ceiling);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    let mut observed = false;
    for _ in 0..260 {
        run.step(InputState::default()).unwrap();
        observed |= run
            .world()
            .get::<CharacterMotor2d>(PLAYER)
            .unwrap()
            .carry_blocked;
        assert!(run.world().world_transform(PLAYER).unwrap().translation[1] + 0.9 < 2.41);
        if state(&run).cursor.phase == PlatformerPhase2d::Blocked {
            break;
        }
    }
    assert!(observed);
    assert_eq!(state(&run).cursor.phase, PlatformerPhase2d::Blocked);
}

#[test]
fn conflicting_pre_physics_writer_faults_before_solver_movement() {
    let mut b = builder().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("test.conflicting_writer")
            .after("platformer2d.follow")
            .before("physics2d.step"),
        |w, _| {
            w.get_mut::<CharacterMotor2d>(PLAYER).unwrap().jump = true;
            Ok(())
        },
    )
    .unwrap();
    let mut run = b.build(scene(PlatformerLinkKind2d::Ride), 17).unwrap();
    let before = run.world().world_transform(PLAYER).unwrap();
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("changed before physics")
    );
    assert_eq!(run.world().world_transform(PLAYER).unwrap(), before);
    assert!(run.step(InputState::default()).is_err());
}
