#[path = "../examples/support/input_contexts.rs"]
mod fixture;
use engine_core::{InputState, SystemDescriptor, input_contexts::*};
use fixture::*;
use serde_json::json;

#[test]
fn combined_fixture_and_save_continuation() {
    assert_eq!(run()["passed"], true);
}
#[test]
fn shared_edges_hold_release_and_expiry() {
    let mut e = engine();
    e.step(frame(&[("confirm", 1.)])).unwrap();
    assert!(
        e.world()
            .action_state("game", "confirm")
            .unwrap()
            .just_pressed
    );
    e.step(frame(&[("confirm", 1.)])).unwrap();
    let a = e.world().action_state("game", "confirm").unwrap();
    assert!(!a.just_pressed);
    assert_eq!(a.held_samples, 2);
    e.step(frame(&[])).unwrap();
    assert!(
        e.world()
            .action_state("game", "confirm")
            .unwrap()
            .just_released
    );
    e.advance(4, InputState::default()).unwrap();
    assert!(
        e.world()
            .buffered_presses("game", "confirm")
            .unwrap()
            .is_empty()
    );
}
#[test]
fn capture_reset_does_not_replay_held_controls_or_drop_logical_buffer() {
    let mut e = engine();
    e.step(frame(&[("confirm", 1.)])).unwrap();
    let saved = e.checkpoint().unwrap();
    e.restore(saved).unwrap();
    let mut input = frame(&[("confirm", 1.)]);
    input.messages.push(capture_reset_message());
    e.step(input).unwrap();
    let a = e.world().action_state("game", "confirm").unwrap();
    assert!(a.awaiting_release);
    assert!(!a.just_pressed && !a.just_released);
    assert_eq!(
        e.world().buffered_presses("game", "confirm").unwrap().len(),
        1
    );
    e.step(frame(&[("confirm", 1.)])).unwrap();
    assert!(!e.world().action_state("game", "confirm").unwrap().held);
    e.step(frame(&[])).unwrap();
    e.step(frame(&[("confirm", 1.)])).unwrap();
    assert!(
        e.world()
            .action_state("game", "confirm")
            .unwrap()
            .just_pressed
    );
}
#[test]
fn pause_freezes_buffer_age_and_resume_requires_release() {
    let mut e = engine();
    e.step(frame(&[("confirm", 1.)])).unwrap();
    e.set_player_paused(true).unwrap();
    e.advance(20, InputState::default()).unwrap();
    assert_eq!(
        e.world().buffered_presses("game", "confirm").unwrap().len(),
        1
    );
    assert!(
        !e.world()
            .action_state("game", "confirm")
            .unwrap()
            .just_pressed
    );
    e.set_player_paused(false).unwrap();
    e.step(frame(&[("confirm", 1.)])).unwrap();
    assert!(!e.world().action_state("game", "confirm").unwrap().held);
}
#[test]
fn owner_destruction_and_uuid_recreation_do_not_revive_context() {
    let mut e = engine();
    edit(&mut e, |w| {
        let o = w.entity_lifetime(OWNER).unwrap();
        w.push_input_context("menu", Some(&o))?;
        Ok(())
    });
    e.step(frame(&[])).unwrap();
    edit(&mut e, |w| {
        w.despawn(OWNER)?;
        w.spawn(OWNER, scene().entities[OWNER].clone())?;
        Ok(())
    });
    e.step(frame(&[("confirm", 1.)])).unwrap();
    assert!(
        e.world()
            .action_state("game", "confirm")
            .unwrap()
            .just_pressed
    );
    assert!(!e.world().action_state("menu", "confirm").unwrap().held);
}
#[test]
fn invalid_saved_edges_and_expiry_are_rejected_atomically() {
    let mut e = engine();
    e.step(frame(&[("confirm", 1.)])).unwrap();
    let before = e.checkpoint().unwrap();
    for field in ["held_samples", "value"] {
        let mut state = e.world().resource_json(INPUT_CONTEXTS).unwrap();
        state["slots"]["game"]["confirm"]["state"][field] = json!(999);
        assert!(
            e.replace_resources([(INPUT_CONTEXTS.into(), state)].into())
                .is_err()
        );
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}
#[test]
fn unknown_context_and_duplicate_push_reject() {
    let mut e = engine();
    edit(&mut e, |w| {
        assert!(w.push_input_context("unknown", None).is_err());
        let id = w.push_input_context("menu", None)?;
        assert!(w.push_input_context("menu", None).is_err());
        assert!(w.remove_input_context(id));
        assert!(!w.remove_input_context(id));
        Ok(())
    });
    let mut b = builder();
    b.add_system(
        SystemDescriptor::new("bad").in_input_context("unknown"),
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(b.build(scene(), 23).is_err());
}
#[test]
fn cancellation_and_buffer_overflow_are_explicit() {
    let mut b = engine_core::EngineBuilder::new();
    b.register_action("press", "Press", 0., 1.).unwrap();
    b.add_plugin(InputContextsPlugin {
        default_context: "game".into(),
        contexts: vec![InputContext {
            name: "game".into(),
            actions: ["press".into()].into(),
            modal: false,
            buffer_samples: 600,
        }],
    })
    .unwrap();
    let mut e = b.build(scene(), 23).unwrap();
    for _ in 0..8 {
        e.step(frame(&[("press", 1.)])).unwrap();
        e.step(frame(&[])).unwrap();
    }
    let before = e.world().resource_json(INPUT_CONTEXTS).unwrap();
    assert!(e.step(frame(&[("press", 1.)])).is_err());
    assert_eq!(before, e.world().resource_json(INPUT_CONTEXTS).unwrap());
    let mut fresh = engine();
    fresh.step(frame(&[("confirm", 1.)])).unwrap();
    edit(&mut fresh, |w| {
        assert_eq!(w.cancel_buffered_presses("game", "confirm")?, 1);
        assert_eq!(w.cancel_buffered_presses("game", "confirm")?, 0);
        Ok(())
    });
}
#[test]
fn invalid_capture_reset_faults_without_input_state_mutation() {
    let mut e = engine();
    let before = e.world().resource_json(INPUT_CONTEXTS).unwrap();
    let mut input = frame(&[]);
    let mut message = capture_reset_message();
    message.payload = json!({"wrong":true});
    input.messages.push(message);
    assert!(e.step(input).is_err());
    assert_eq!(before, e.world().resource_json(INPUT_CONTEXTS).unwrap());
}

#[test]
fn nonmodal_context_consumes_only_its_declared_actions() {
    let mut b = engine_core::EngineBuilder::new();
    for name in ["move", "confirm", "menu"] {
        b.register_action(name, "Input", -1., 1.).unwrap();
    }
    let mut declarations = declarations();
    declarations.contexts[1].modal = false;
    b.add_plugin(declarations).unwrap();
    let mut e = b.build(scene(), 23).unwrap();
    edit(&mut e, |w| {
        w.push_input_context("menu", None)?;
        Ok(())
    });
    e.step(frame(&[("move", -1.), ("confirm", 1.)])).unwrap();
    assert_eq!(e.world().action_state("game", "move").unwrap().value, -1.);
    assert_eq!(e.world().action_state("game", "confirm").unwrap().value, 0.);
    assert!(
        e.world()
            .action_state("menu", "confirm")
            .unwrap()
            .just_pressed
    );
}
#[test]
fn expired_owner_cancels_buffers_even_during_pause() {
    let mut e = engine();
    edit(&mut e, |w| {
        let owner = w.entity_lifetime(OWNER).unwrap();
        w.push_input_context("menu", Some(&owner))?;
        Ok(())
    });
    e.step(frame(&[("confirm", 1.)])).unwrap();
    assert_eq!(
        e.world().buffered_presses("menu", "confirm").unwrap().len(),
        1
    );
    e.set_player_paused(true).unwrap();
    edit(&mut e, |w| w.despawn(OWNER).map(|_| ()));
    e.step(frame(&[])).unwrap();
    assert!(
        e.world()
            .buffered_presses("menu", "confirm")
            .unwrap()
            .is_empty()
    );
}
#[test]
fn inactive_owner_releases_routing_without_reviving_held_input() {
    let mut e = engine();
    edit(&mut e, |w| {
        let owner = w.entity_lifetime(OWNER).unwrap();
        w.push_input_context("menu", Some(&owner))?;
        Ok(())
    });
    e.step(frame(&[("confirm", 1.)])).unwrap();
    edit(&mut e, |w| w.set_entity_active(OWNER, false));
    e.step(frame(&[("confirm", 1.)])).unwrap();
    assert!(
        e.world()
            .action_state("game", "confirm")
            .unwrap()
            .awaiting_release
    );
    assert!(
        e.world()
            .buffered_presses("menu", "confirm")
            .unwrap()
            .is_empty()
    );
}
#[test]
fn declarations_and_saved_buffer_bounds_are_checked() {
    for mutation in ["unknown_action", "unknown_default", "duration", "duplicate"] {
        let mut b = engine_core::EngineBuilder::new();
        for name in ["move", "confirm", "menu"] {
            b.register_action(name, "Input", -1., 1.).unwrap();
        }
        let mut d = declarations();
        match mutation {
            "unknown_action" => {
                d.contexts[0].actions.insert("missing".into());
            }
            "unknown_default" => d.default_context = "missing".into(),
            "duration" => d.contexts[0].buffer_samples = 601,
            _ => d.contexts.push(d.contexts[0].clone()),
        }
        assert!(b.add_plugin(d).is_err());
    }
    let mut e = engine();
    e.step(frame(&[("confirm", 1.)])).unwrap();
    let original = e.checkpoint().unwrap();
    let mut state = e.world().resource_json(INPUT_CONTEXTS).unwrap();
    state["slots"]["game"]["confirm"]["buffer"][0]["sample"] = json!(2);
    assert!(
        e.replace_resources([(INPUT_CONTEXTS.into(), state)].into())
            .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), original);
}
