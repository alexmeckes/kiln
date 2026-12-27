#[path = "../examples/support/navigation_passage_fixture.rs"]
mod fixture;
#[test]
fn fifo_passage_drains_both_directions_with_exact_saves() {
    fixture::run("fifo").unwrap();
}

navigation_cases!(
    lifecycle_and_blocked_exit_continuations,
    &fixture::CASES[1..],
    run,
    axis_z,
    cancel_waiter,
    cancel_inside,
    destroy_inside,
    actor_reuse,
    scope_cancel,
    blocked_exit,
    pause,
    pool_reuse,
);

use engine_core::{Checkpoint, InputState};
use engine_physics::*;
use serde_json::json;
fn sign(cp: &mut Checkpoint) {
    cp.checksum = engine_core::canonical_hash(&(
        cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
}
#[test]
fn malformed_saved_bindings_and_gate_are_rejected_without_mutation() {
    let (mut e, _) = fixture::start(false).unwrap();
    e.advance(3, InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    for variant in 0..8 {
        let mut cp = before.clone();
        match variant {
            0 => {
                cp.scene
                    .entities
                    .get_mut(&fixture::actor(1))
                    .unwrap()
                    .components
                    .get_mut(NAVIGATION_AGENT_STATE)
                    .unwrap()["sample"]
                    .as_object_mut()
                    .unwrap()
                    .remove("passage_gate");
            }
            1 => {
                cp.resources.get_mut(NAVIGATION_PASSAGES).unwrap()["requests"][fixture::actor(1)]
                    ["observation"]["waiting_slot"] = json!(31)
            }
            2 => {
                cp.resources.get_mut(NAVIGATION_PASSAGES).unwrap()["requests"][fixture::actor(1)]
                    ["observation"]["phase"] = json!("completed")
            }
            3 => {
                cp.resources.get_mut(NAVIGATION_PASSAGES).unwrap()["requests"][fixture::actor(1)]
                    ["gate"]["boundary"] = json!(0.)
            }
            5 => {
                cp.resources.get_mut(NAVIGATION_PASSAGES).unwrap()["requests"][fixture::actor(1)]
                    ["observation"]["phase"] = json!("crossing");
            }
            7 => {
                cp.resources.get_mut(NAVIGATION_PASSAGES).unwrap()["requests"][fixture::actor(1)]
                    ["observation"]["withdrawn"] = json!(true);
            }
            6 => {
                cp.resources.get_mut(NAVIGATION_PASSAGES).unwrap()["requests"][fixture::actor(1)]
                    ["sampled_tick"] = json!(before.tick + 1);
            }
            _ => {
                let pool = cp.resources[NAVIGATION_PASSAGES]["pools"][0].clone();
                cp.resources.get_mut(NAVIGATION_PASSAGES).unwrap()["pools"]
                    .as_array_mut()
                    .unwrap()
                    .push(pool);
            }
        }
        sign(&mut cp);
        assert!(e.restore(cp).is_err(), "variant {variant}");
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}
#[test]
fn passage_owns_navigation_and_geometry_until_retired() {
    let (e, requests) = fixture::start(false).unwrap();
    for edit in 0..4 {
        assert!(
            e.edited_candidate(|w| match edit {
                0 => move_navigation_to(w, &fixture::actor(0), [0.; 3]).map(|_| ()),
                1 => cancel_navigation(w, &fixture::actor(0)).map(|_| ()),
                2 => {
                    w.get_mut::<NavigationPassage>(fixture::PASSAGE)
                        .unwrap()
                        .max[0] = 1.1;
                    Ok(())
                }
                _ => take_navigation_passage(w, &requests[0]).map(|_| ()),
            })
            .is_err()
        );
    }
    let mut e = e
        .edited_candidate(|w| {
            for r in &requests {
                cancel_navigation_passage(w, r)?;
                take_navigation_passage(w, r)?;
            }
            retire_navigation_passage(w, fixture::PASSAGE)?;
            w.get_mut::<NavigationPassage>(fixture::PASSAGE)
                .unwrap()
                .max[0] = 1.05;
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    assert!(
        e.edited_candidate(|w| request_navigation_passage(
            w,
            &fixture::actor(0),
            fixture::PASSAGE,
            0,
            None
        )
        .map(|_| ()))
            .is_ok()
    );
}
#[test]
fn invalid_layout_or_admission_cannot_allocate_a_request() {
    let mut source = fixture::scene(false);
    let v = source
        .entities
        .get_mut(fixture::PASSAGE)
        .unwrap()
        .components
        .get_mut(NAVIGATION_PASSAGE)
        .unwrap();
    v["ends"][0]["waiting"][1] = v["ends"][0]["waiting"][0].clone();
    assert!(fixture::builder().unwrap().build(source, 19).is_err());
    let e = fixture::builder()
        .unwrap()
        .build(fixture::scene(false), 19)
        .unwrap();
    let before = e.checkpoint().unwrap();
    for side in [1, 2] {
        assert!(
            e.edited_candidate(|w| request_navigation_passage(
                w,
                &fixture::actor(0),
                fixture::PASSAGE,
                side,
                None
            )
            .map(|_| ()))
                .is_err()
        );
    }
    assert_eq!(e.checkpoint().unwrap(), before);
}

#[test]
fn paused_admission_grants_capacity_without_advancing_or_restarting_motion() {
    let (mut engine, requests) = fixture::start(false).unwrap();
    engine.set_player_paused(true).unwrap();
    let tick = engine.world().tick();
    let foot = navigation_agent_foot(engine.world(), &fixture::actor(0)).unwrap();
    engine.advance(3, InputState::default()).unwrap();
    assert_eq!(engine.world().tick(), tick);
    assert_eq!(
        navigation_agent_foot(engine.world(), &fixture::actor(0)).unwrap(),
        foot
    );
    assert!(engine.world().reservation_is_held(&requests[0]).unwrap());
    let saved = engine.checkpoint().unwrap();
    let mut restored = engine.restored_candidate(saved).unwrap();
    engine.set_player_paused(false).unwrap();
    restored.set_player_paused(false).unwrap();
    engine.advance(5, InputState::default()).unwrap();
    restored.advance(5, InputState::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn wrong_side_and_off_surface_points_leave_capacity_and_scopes_unchanged() {
    let mut source = fixture::scene(false);
    source
        .entities
        .get_mut(fixture::PASSAGE)
        .unwrap()
        .components
        .get_mut(NAVIGATION_PASSAGE)
        .unwrap()["ends"][0]["waiting"][0] = json!([-100., 0., -2.]);
    let mut engine = fixture::builder().unwrap().build(source, 19).unwrap();
    let before = engine.checkpoint().unwrap();
    // Inspect state inside the candidate to exercise the operation's own preflight,
    // not just edited_candidate's transaction rollback.
    assert!(
        engine
            .edited_candidate(|world| {
                let reservations = world.resource_json(engine_core::reservations::RESERVATIONS)?;
                let scopes = world.resource_json(engine_core::scopes::OWNERSHIP_SCOPES)?;
                assert!(
                    request_navigation_passage(
                        world,
                        &fixture::actor(0),
                        fixture::PASSAGE,
                        0,
                        None
                    )
                    .is_err()
                );
                assert_eq!(
                    reservations,
                    world.resource_json(engine_core::reservations::RESERVATIONS)?
                );
                assert_eq!(
                    scopes,
                    world.resource_json(engine_core::scopes::OWNERSHIP_SCOPES)?
                );
                Ok(())
            })
            .is_ok()
    );
    assert_eq!(engine.checkpoint().unwrap(), before);
    engine.step(InputState::default()).unwrap();
}

#[test]
fn cancelled_scope_cannot_admit_the_next_holder_into_an_occupied_passage() {
    let (mut engine, requests) = fixture::start(false).unwrap();
    let mut cancelled = false;
    let mut observed_reassigned_capacity = false;
    for _ in 0..500 {
        let first = navigation_agent_foot(engine.world(), &fixture::actor(0)).unwrap();
        if !cancelled && first[0].abs() < 0.3 && first[2].abs() < 0.58 {
            engine = engine
                .edited_candidate(|world| {
                    let scope =
                        serde_json::from_value(
                            world.resource_json(NAVIGATION_PASSAGES)?["requests"]
                                [fixture::actor(0)]["scope"]
                                .clone(),
                        )
                        .map_err(|e| e.to_string())?;
                    world.cancel_scope(&scope).map(|_| ())
                })
                .unwrap();
            cancelled = true;
        }
        engine.step(InputState::default()).unwrap();
        // Fixture capsule radius 0.4 plus skin 0.02, with world bounds
        // X [-1,1], Z [-0.58,0.58]. All actors stand on the same floor.
        let occupied: Vec<_> = (0..4)
            .filter(|i| {
                let foot = navigation_agent_foot(engine.world(), &fixture::actor(*i)).unwrap();
                foot[0].abs() <= 1.42 && foot[2].abs() <= 1.0
            })
            .collect();
        assert!(
            occupied.len() <= 1,
            "overlapping passage occupants: {occupied:?}"
        );
        if cancelled
            && occupied.contains(&0)
            && engine.world().reservation_is_held(&requests[1]).unwrap()
        {
            observed_reassigned_capacity = true;
            let next = navigation_agent_foot(engine.world(), &fixture::actor(1)).unwrap();
            assert!(
                next[0] > 1.42,
                "new grant entered before the old body cleared"
            );
        }
    }
    assert!(cancelled && observed_reassigned_capacity);
}
