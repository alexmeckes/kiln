#[path = "../examples/support/navigation_route_passage_fixture.rs"]
mod fixture;
#[test]
fn automatic_two_door_trip_preserves_logical_goal_and_identity() {
    fixture::run("normal").unwrap();
}

navigation_cases!(
    lifecycle_planners_and_saved_continuation,
    &fixture::CASES[1..],
    run,
    queue,
    budgeted,
    shared,
    smoothing,
    redirect,
    cancel,
    blocked,
    pause,
);

use engine_core::{Checkpoint, InputState};
use engine_physics::*;
use serde_json::json;
fn sign(c: &mut Checkpoint) {
    c.checksum = engine_core::canonical_hash(&(
        c.format,
        &c.engine,
        &c.catalog_hash,
        &c.scene_revision,
        c.tick,
        c.seed,
        &c.scene,
        &c.resources,
        &c.events,
    ))
    .unwrap();
}
#[test]
fn forged_logical_ownership_and_sample_gates_reject_atomically() {
    for steps in [1, 3] {
        let mut e = fixture::start("normal").unwrap();
        e.advance(steps, InputState::default()).unwrap();
        let before = e.checkpoint().unwrap();
        for variant in 0..7 {
            let mut c = before.clone();
            let id = fixture::actor(0);
            match variant {
                0 => {
                    c.resources.get_mut(NAVIGATION_PASSAGE_ROUTES).unwrap()["trips"]
                        .as_object_mut()
                        .unwrap()
                        .remove(&id);
                }
                1 => {
                    c.resources.get_mut(NAVIGATION_PASSAGE_ROUTES).unwrap()["trips"][&id]["goal"] =
                        json!([123., 0., 0.]);
                }
                2 => {
                    c.resources.get_mut(NAVIGATION_PASSAGE_ROUTES).unwrap()["trips"][&id]["sample_tick"] =
                        json!(c.tick + 1);
                }
                3 => {
                    c.scene
                        .entities
                        .get_mut(&id)
                        .unwrap()
                        .components
                        .get_mut(NAVIGATION_AGENT_STATE)
                        .unwrap()["sample"]["route_passage_gates"] = json!([]);
                    c.resources.get_mut(NAVIGATION_PASSAGE_ROUTES).unwrap()["trips"]
                        .as_object_mut()
                        .unwrap()
                        .remove(&id);
                }
                4 => {
                    c.resources.get_mut(NAVIGATION_PASSAGE_ROUTES).unwrap()["trips"][&id]["request"]
                        ["kind"] = json!("cancel");
                }
                5 => {
                    if steps == 1 {
                        c.resources.get_mut(NAVIGATION_PASSAGE_ROUTES).unwrap()["trips"][&id]["pending"]
                            ["side"] = json!(1);
                    } else {
                        c.resources.get_mut(NAVIGATION_PASSAGE_ROUTES).unwrap()["trips"][&id]["active"] =
                            json!(null);
                    }
                }
                _ => {
                    c.resources.get_mut(NAVIGATION_PASSAGE_ROUTES).unwrap()["trips"][&id]["request"]
                        ["submitted_tick"] = json!(c.tick + 1);
                }
            }
            sign(&mut c);
            assert!(e.restore(c).is_err(), "stage {steps} variant {variant}");
            assert_eq!(e.checkpoint().unwrap(), before);
        }
    }
}
#[test]
fn wiring_rejects_missing_duplicate_and_misaligned_portals() {
    for kind in 0..4 {
        let mut s = fixture::scene(false);
        match kind {
            0 => {
                s.entities
                    .get_mut(fixture::PASSAGE)
                    .unwrap()
                    .components
                    .remove(NAVIGATION_PASSAGE);
            }
            1 => {
                s.entities
                    .get_mut(fixture::PASSAGE)
                    .unwrap()
                    .components
                    .get_mut(NAVIGATION_PASSAGE_ROUTE)
                    .unwrap()["portals"][1] = json!("ed000000-0000-4000-9000-00000000000c");
            }
            2 => {
                let e = s.entities[fixture::PASSAGE].clone();
                s.entities.insert(fixture::SECOND.into(), e);
            }
            _ => {
                s.entities
                    .get_mut(fixture::PASSAGE)
                    .unwrap()
                    .components
                    .get_mut(NAVIGATION_PASSAGE)
                    .unwrap()["min"][0] = json!(-1.0005);
            }
        }
        assert!(
            fixture::builder("normal").unwrap().build(s, 23).is_err(),
            "variant {kind}"
        );
    }
}
#[test]
fn changed_goal_before_admission_drops_the_old_selection() {
    let mut e = fixture::start("normal").unwrap();
    e.step(InputState::default()).unwrap();
    assert!(
        inspect_navigation_passage_route(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .waiting_for_capacity
    );
    e = e
        .edited_candidate(|w| move_navigation_to(w, &fixture::actor(0), [-6., 0., -3.]).map(|_| ()))
        .unwrap();
    let mut cold = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    for _ in 0..180 {
        e.step(InputState::default()).unwrap();
        cold.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), cold.checkpoint().unwrap());
    }
    let o = inspect_navigation_passage_route(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap();
    assert_eq!(o.admissions, 0);
    assert_eq!(o.request.revision, 2);
    assert_eq!(
        inspect_navigation_request(e.world(), &fixture::actor(0))
            .unwrap()
            .status,
        NavigationStatus::Arrived
    );
}
#[test]
fn first_planned_tick_gates_a_fast_actor_before_ticket_admission() {
    let mut s = fixture::scene(false);
    let e = s.entities.get_mut(&fixture::actor(0)).unwrap();
    e.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([-1.43, 1., 0.]);
    e.components.get_mut(NAV_AGENT).unwrap()["speed"] = json!(100.);
    e.components.get_mut(CHARACTER_CONTROLLER).unwrap()["max_speed"] = json!(100.);
    let mut e = fixture::builder("normal")
        .unwrap()
        .build(s, 23)
        .unwrap()
        .edited_candidate(|w| {
            move_navigation_to(w, &fixture::actor(0), fixture::goal(0)).map(|_| ())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    assert!(navigation_agent_foot(e.world(), &fixture::actor(0)).unwrap()[0] < -1.42);
    assert_eq!(
        inspect_navigation_passage_route(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .admissions,
        0
    );
    e.restored_candidate(e.checkpoint().unwrap()).unwrap();
}
#[test]
fn actor_replacement_does_not_inherit_goal_or_ticket() {
    let mut e = fixture::start("normal").unwrap();
    for _ in 0..300 {
        e.step(InputState::default()).unwrap();
        if navigation_agent_foot(e.world(), &fixture::actor(0)).unwrap()[0].abs() < 0.3 {
            break;
        }
    }
    let old = inspect_navigation_passage_route(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap()
        .ticket
        .unwrap();
    e = e
        .edited_candidate(|w| {
            w.despawn(&fixture::actor(0))?;
            w.spawn_batch(std::collections::BTreeMap::from([(
                fixture::actor(0),
                fixture::scene(false)
                    .entities
                    .remove(&fixture::actor(0))
                    .unwrap(),
            )]))?;
            Ok(())
        })
        .unwrap();
    let mut cold = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    for _ in 0..3 {
        e.step(InputState::default()).unwrap();
        cold.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), cold.checkpoint().unwrap());
    }
    assert!(e.world().reservation_observation(&old).unwrap().is_none());
    assert_eq!(
        e.world()
            .get::<NavigationAgent>(&fixture::actor(0))
            .unwrap()
            .destination,
        None
    );
    assert_eq!(
        inspect_navigation_passage_route(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .goal,
        None
    );
}

#[test]
fn changed_closure_replans_before_admitting_a_stale_selection() {
    let mut e = fixture::start("normal").unwrap();
    e.step(InputState::default()).unwrap();
    let closed = "ed000000-0000-4000-9000-000000000001".to_string();
    e = e
        .edited_candidate(|w| {
            w.get_mut::<NavigationAgent>(&fixture::actor(0))
                .unwrap()
                .excluded_regions
                .insert(closed.clone());
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_passage_route(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .admissions,
        0
    );
    assert_eq!(
        inspect_navigation_request(e.world(), &fixture::actor(0))
            .unwrap()
            .status,
        NavigationStatus::Unreachable
    );
    let mut cold = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    let edit = |w: &mut engine_core::EngineWorld| {
        w.get_mut::<NavigationAgent>(&fixture::actor(0))
            .unwrap()
            .excluded_regions
            .clear();
        move_navigation_to(w, &fixture::actor(0), fixture::goal(0)).map(|_| ())
    };
    e = e.edited_candidate(edit).unwrap();
    cold = cold.edited_candidate(edit).unwrap();
    for _ in 0..1400 {
        e.step(InputState::default()).unwrap();
        cold.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), cold.checkpoint().unwrap());
        if inspect_navigation_request(e.world(), &fixture::actor(0))
            .unwrap()
            .status
            == NavigationStatus::Arrived
        {
            break;
        }
    }
    let o = inspect_navigation_request(e.world(), &fixture::actor(0)).unwrap();
    assert_eq!(o.status, NavigationStatus::Arrived);
    assert_eq!(o.revision, 2);
}
#[test]
fn automatic_admission_and_acknowledgement_cannot_be_stolen_by_manual_controls() {
    let mut e = fixture::start("normal").unwrap();
    assert!(
        e.edited_candidate(|w| request_navigation_passage(
            w,
            &fixture::actor(0),
            fixture::PASSAGE,
            0,
            None
        )
        .map(|_| ()))
            .is_err()
    );
    e.advance(3, InputState::default()).unwrap();
    let ticket = inspect_navigation_passage_route(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap()
        .ticket
        .unwrap();
    assert!(
        e.edited_candidate(|w| {
            cancel_navigation(w, &fixture::actor(0))?;
            take_navigation_passage(w, &ticket).map(|_| ())
        })
        .is_err()
    );
}

#[test]
fn carving_or_traversal_cannot_silently_bypass_bound_entries() {
    for carve in [false, true] {
        let mut source = fixture::scene(false);
        if carve {
            let mut blocker = fixture::scene(true)
                .entities
                .remove(fixture::BLOCKER)
                .unwrap();
            let mesh = source.entities[&fixture::actor(0)].components[NAV_AGENT]["mesh"]
                .as_str()
                .unwrap()
                .to_string();
            blocker.components.insert(
                NAVIGATION_OBSTACLE.into(),
                json!(NavigationObstacle {
                    mesh,
                    half_extents: [0.1, 1., 0.5],
                    enabled: true,
                    carve: true
                }),
            );
            source.entities.insert(fixture::BLOCKER.into(), blocker);
        } else {
            source
                .entities
                .get_mut(&fixture::actor(0))
                .unwrap()
                .components
                .get_mut(NAV_AGENT)
                .unwrap()["traversal"] = json!(true);
        }
        assert!(
            fixture::builder("normal")
                .unwrap()
                .build(source, 23)
                .is_err()
        );
    }
}
