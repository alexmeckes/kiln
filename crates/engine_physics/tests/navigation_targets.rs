#[path = "../examples/support/navigation_target_fixture.rs"]
mod fixture;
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
fn moving_target_crosses_both_doors_and_returns_with_cold_saves() {
    fixture::run("moving").unwrap();
}
#[test]
fn forged_target_state_rejects_without_mutating_live_engine() {
    let mut e = fixture::start("moving").unwrap();
    e.advance(10, InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    for variant in 0..8 {
        let mut c = before.clone();
        let id = fixture::actor(0);
        let state = c.resources.get_mut(NAVIGATION_TARGETS).unwrap();
        match variant {
            0 => state["actors"][&id]["target"]["generation"] = json!(999),
            1 => state["actors"][&id]["last_update_tick"] = json!(c.tick + 1),
            2 => state["actors"][&id]["issued_goal"] = json!([99., 0., 0.]),
            3 => state["actors"][&id]["sample"]["point"] = json!([99., 0., 0.]),
            4 => state["actors"].as_object_mut().unwrap().clear(),
            5 => state["serial"] = json!(0),
            6 => {
                c.scene
                    .entities
                    .get_mut(&id)
                    .unwrap()
                    .components
                    .get_mut(NAVIGATION_AGENT_STATE)
                    .unwrap()["sample"]["target_request"] = json!(999)
            }
            _ => {
                c.scene
                    .entities
                    .get_mut(&id)
                    .unwrap()
                    .components
                    .get_mut(NAVIGATION_AGENT_STATE)
                    .unwrap()["sample"]["target_request"] = json!(null)
            }
        }
        sign(&mut c);
        assert!(e.restore(c).is_err(), "variant {variant}");
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}
#[test]
fn target_replacement_requires_explicit_acquisition() {
    let mut e = fixture::start("moving").unwrap();
    e = e
        .edited_candidate(|w| {
            w.despawn(fixture::TARGET)?;
            w.spawn(fixture::TARGET, fixture::target_entity([12., 0., 0.]))
        })
        .unwrap();
    e.advance(3, InputState::default()).unwrap();
    let old = inspect_navigation_target(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap();
    assert_eq!(old.phase, NavigationTargetPhase::Lost);
    assert_eq!(old.updates, 0);
    e = e
        .edited_candidate(|w| {
            follow_navigation_target(w, &fixture::actor(0), fixture::TARGET).map(|_| ())
        })
        .unwrap();
    e.advance(3, InputState::default()).unwrap();
    let new = inspect_navigation_target(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap();
    assert_eq!(new.request, 2);
    assert_ne!(old.target, new.target);
    assert_eq!(new.phase, NavigationTargetPhase::Following);
    e.restored_candidate(e.checkpoint().unwrap()).unwrap();
}
#[test]
fn point_control_releases_tracking_and_invalid_target_is_atomic() {
    let mut e = fixture::start("moving").unwrap();
    let before = e.checkpoint().unwrap();
    for target in [
        fixture::actor(0),
        "ed000000-0000-4000-b000-000000000099".into(),
    ] {
        assert!(
            e.edited_candidate(
                |w| follow_navigation_target(w, &fixture::actor(0), &target).map(|_| ())
            )
            .is_err()
        );
        assert_eq!(before, e.checkpoint().unwrap());
    }
    e = e
        .edited_candidate(|w| move_navigation_to(w, &fixture::actor(0), [-6., 0., -2.]).map(|_| ()))
        .unwrap();
    e.advance(3, InputState::default()).unwrap();
    let o = inspect_navigation_target(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap();
    assert_eq!(o.phase, NavigationTargetPhase::Cancelled);
    assert_eq!(o.updates, 0);
    assert_eq!(
        inspect_navigation_request(e.world(), &fixture::actor(0))
            .unwrap()
            .destination,
        Some([-6., 0., -2.])
    );
}
#[test]
fn offsets_use_composed_world_origin() {
    let mut scene = fixture::scene();
    let parent = "ed000000-0000-4000-b000-000000000002";
    scene
        .entities
        .insert(parent.into(), fixture::target_entity([4., 2., 3.]));
    scene.entities.get_mut(fixture::TARGET).unwrap().parent = Some(parent.into());
    scene
        .entities
        .get_mut(&fixture::actor(0))
        .unwrap()
        .components
        .get_mut(NAVIGATION_TARGET_SETTINGS)
        .unwrap()["offset"] = json!([1., -2., -3.]);
    let mut e = fixture::build(scene, "moving")
        .unwrap()
        .edited_candidate(|w| {
            follow_navigation_target(w, &fixture::actor(0), fixture::TARGET).map(|_| ())
        })
        .unwrap();
    e.advance(3, InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_target(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .sampled_point,
        Some([3., 0., 0.])
    );
    e.restored_candidate(e.checkpoint().unwrap()).unwrap();
}
#[test]
fn budget_rotates_across_more_than_eight_followers() {
    let mut scene = fixture::scene();
    let template = scene.entities[&fixture::actor(0)].clone();
    scene.entities.insert(
        fixture::TARGET.into(),
        fixture::target_entity([-20., 0., 0.]),
    );
    for i in 0..20 {
        let mut entity = template.clone();
        entity.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([-30. + (i % 5) as f32 * 2., 1., -12. + (i / 5) as f32 * 2.]);
        scene.entities.insert(fixture::actor(i), entity);
    }
    let mut e = fixture::build(scene, "moving")
        .unwrap()
        .edited_candidate(|w| {
            for i in 0..20 {
                follow_navigation_target(w, &fixture::actor(i), fixture::TARGET)?;
            }
            Ok(())
        })
        .unwrap();
    for _ in 0..5 {
        e.step(InputState::default()).unwrap();
        let cp = e.checkpoint().unwrap();
        assert!(
            cp.resources[NAVIGATION_TARGETS]["updates_this_tick"]
                .as_u64()
                .unwrap()
                <= 8
        );
    }
    for i in 0..20 {
        assert_eq!(
            inspect_navigation_target(e.world(), &fixture::actor(i))
                .unwrap()
                .unwrap()
                .updates,
            1,
            "actor {i}"
        );
    }
    e.restored_candidate(e.checkpoint().unwrap()).unwrap();
}
#[test]
fn holding_uses_a_distinct_resume_distance() {
    let mut e = fixture::start("moving")
        .unwrap()
        .edited_candidate(|w| fixture::move_target(w, [-3., 0., -2.]))
        .unwrap();
    for _ in 0..200 {
        e.step(InputState::default()).unwrap();
        if inspect_navigation_target(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .phase
            == NavigationTargetPhase::Holding
        {
            break;
        }
    }
    let held = inspect_navigation_target(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap();
    assert_eq!(held.phase, NavigationTargetPhase::Holding);
    for i in 0..40 {
        e = e
            .edited_candidate(|w| {
                fixture::move_target(w, [-3. + if i % 2 == 0 { 0.05 } else { -0.05 }, 0., -2.])
            })
            .unwrap();
        e.step(InputState::default()).unwrap();
        let now = inspect_navigation_target(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap();
        assert_eq!(now.phase, NavigationTargetPhase::Holding);
        assert_eq!(now.updates, held.updates);
    }
    e = e
        .edited_candidate(|w| fixture::move_target(w, [-1.8, 0., -2.]))
        .unwrap();
    e.advance(2, InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_target(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .phase,
        NavigationTargetPhase::Following
    );
}
#[test]
fn follower_replacement_does_not_inherit_target() {
    let mut e = fixture::start("moving").unwrap();
    e.advance(4, InputState::default()).unwrap();
    e = e
        .edited_candidate(|w| {
            w.despawn(&fixture::actor(0))?;
            w.spawn(
                &fixture::actor(0),
                fixture::scene().entities[&fixture::actor(0)].clone(),
            )
        })
        .unwrap();
    e.advance(3, InputState::default()).unwrap();
    assert!(
        inspect_navigation_target(e.world(), &fixture::actor(0))
            .unwrap()
            .is_none()
    );
}
#[test]
fn disabled_followers_do_not_issue_updates_but_target_loss_still_cancels() {
    let mut e = fixture::start("moving")
        .unwrap()
        .edited_candidate(|w| {
            let mut a = w
                .get::<NavigationAgent>(&fixture::actor(0))
                .unwrap()
                .clone();
            a.enabled = false;
            w.insert(&fixture::actor(0), a)
        })
        .unwrap();
    e.advance(5, InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_target(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .updates,
        0
    );
    e = e
        .edited_candidate(|w| w.despawn(fixture::TARGET).map(|_| ()))
        .unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_target(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .phase,
        NavigationTargetPhase::Lost
    );
}
#[test]
fn target_settings_reject_invalid_ranges() {
    for (field, value) in [
        ("update_interval", json!(0)),
        ("stopping_distance", json!(3)),
        ("resume_distance", json!(0.1)),
        ("movement_threshold", json!(0)),
    ] {
        let mut s = fixture::scene();
        s.entities
            .get_mut(&fixture::actor(0))
            .unwrap()
            .components
            .get_mut(NAVIGATION_TARGET_SETTINGS)
            .unwrap()[field] = value;
        assert!(fixture::build(s, "moving").is_err(), "{field}");
    }
}
#[test]
fn target_leaving_a_passage_does_not_strand_its_follower() {
    let mut e = fixture::start("moving")
        .unwrap()
        .edited_candidate(|w| fixture::move_target(w, [-0.95, 0., 0.]))
        .unwrap();
    e.advance(100, InputState::default()).unwrap();
    let waiting = inspect_navigation_target(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap();
    assert_eq!(waiting.phase, NavigationTargetPhase::WaitingForTargetExit);
    assert_eq!(waiting.updates, 0);
    e = e
        .edited_candidate(|w| fixture::move_target(w, [12., 0., 0.]))
        .unwrap();
    e.advance(1400, InputState::default()).unwrap();
    let t = inspect_navigation_target(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap();
    assert_eq!(
        t.phase,
        NavigationTargetPhase::Holding,
        "target={t:?}, foot={:?}, physical={:?}, agent={:?}",
        navigation_agent_foot(e.world(), &fixture::actor(0)),
        e.world().get::<NavigationAgentState>(&fixture::actor(0)),
        e.world().get::<NavigationAgent>(&fixture::actor(0))
    );
}
#[test]
fn stale_continuation_waits_for_update_budget_without_recrossing() {
    let mut scene = fixture::scene();
    scene
        .entities
        .get_mut(&fixture::actor(0))
        .unwrap()
        .components
        .get_mut(NAVIGATION_TARGET_SETTINGS)
        .unwrap()["update_interval"] = json!(3600);
    scene.entities.insert(
        fixture::TARGET.into(),
        fixture::target_entity([12., 0., 0.]),
    );
    let mut e = fixture::build(scene, "moving")
        .unwrap()
        .edited_candidate(|w| {
            follow_navigation_target(w, &fixture::actor(0), fixture::TARGET).map(|_| ())
        })
        .unwrap();
    let mut crossing = false;
    for _ in 0..400 {
        e.step(InputState::default()).unwrap();
        if inspect_navigation_passage_route(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .phase
            == Some(NavigationPassagePhase::Crossing)
        {
            crossing = true;
            break;
        }
    }
    assert!(crossing);
    e = e
        .edited_candidate(|w| fixture::move_target(w, [-6., 0., 0.]))
        .unwrap();
    e.advance(700, InputState::default()).unwrap();
    let p = inspect_navigation_passage_route(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap();
    assert_eq!(p.completed, 1);
    assert_eq!(p.admissions, 1);
    assert!(p.ticket.is_none());
    let t = inspect_navigation_target(e.world(), &fixture::actor(0))
        .unwrap()
        .unwrap();
    assert_eq!(t.issued_goal, None);
    assert_eq!(t.updates, 1);
    let mut cold = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    for _ in 0..5 {
        e.step(InputState::default()).unwrap();
        cold.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), cold.checkpoint().unwrap());
    }
}
#[test]
fn target_loss_inside_a_door_clears_before_releasing() {
    let mut e = fixture::start("moving")
        .unwrap()
        .edited_candidate(|w| fixture::move_target(w, [12., 0., 0.]))
        .unwrap();
    let mut inside = false;
    for _ in 0..400 {
        e.step(InputState::default()).unwrap();
        if navigation_agent_foot(e.world(), &fixture::actor(0)).unwrap()[0].abs() < 0.3 {
            inside = true;
            break;
        }
    }
    assert!(inside);
    e = e
        .edited_candidate(|w| w.despawn(fixture::TARGET).map(|_| ()))
        .unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_target(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .phase,
        NavigationTargetPhase::Lost
    );
    assert_eq!(
        inspect_navigation_passage_route(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .phase,
        Some(NavigationPassagePhase::Clearing)
    );
    let mut cold = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    for _ in 0..250 {
        e.step(InputState::default()).unwrap();
        cold.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), cold.checkpoint().unwrap());
    }
    assert!(
        inspect_navigation_passage_route(e.world(), &fixture::actor(0))
            .unwrap()
            .unwrap()
            .ticket
            .is_none()
    );
}
#[test]
fn target_plugin_supports_plain_navigation_and_either_passage_installation_order() {
    for passages in [false, true] {
        let mut b = engine_core::EngineBuilder::new();
        b.add_plugin(engine_core::scopes::OwnershipScopesPlugin)
            .unwrap();
        b.add_plugin(engine_core::reservations::ReservationsPlugin)
            .unwrap();
        b.add_plugin(engine_features::FeaturesPlugin).unwrap();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_plugin(PhysicsNavigationPlugin).unwrap();
        b.add_plugin(PhysicsNavigationTargetsPlugin).unwrap();
        let mut scene = fixture::scene();
        if passages {
            b.add_plugin(PhysicsNavigationPassagesPlugin).unwrap();
        } else {
            for entity in scene.entities.values_mut() {
                entity.components.remove(NAVIGATION_PASSAGE_ROUTE);
                entity.components.remove(NAVIGATION_PASSAGE);
            }
        }
        let mut e = b
            .build(scene, 23)
            .unwrap()
            .edited_candidate(|w| {
                follow_navigation_target(w, &fixture::actor(0), fixture::TARGET).map(|_| ())
            })
            .unwrap();
        e.advance(20, InputState::default()).unwrap();
        assert_eq!(
            inspect_navigation_target(e.world(), &fixture::actor(0))
                .unwrap()
                .unwrap()
                .updates,
            1
        );
        e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    }
}
