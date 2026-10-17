#[path = "../examples/support/core_primitives.rs"]
mod fixture;
use engine_core::{
    InputState, SystemDescriptor, Transform, messages::*, processing::ProcessMode,
    queries::RuntimeQuery, reparent::ReparentMode,
};
use fixture::*;
use serde_json::json;
#[test]
fn composition_and_saved_continuation() {
    assert_eq!(run()["passed"], true);
}
#[test]
fn message_overflow_is_atomic_and_slow_reader_pins_retention() {
    let mut e = engine();
    let a = subscribe(&mut e, CHILD);
    let b = subscribe(&mut e, OTHER);
    edit(&mut e, |w| {
        for n in 0..MAX_MESSAGES {
            w.publish_message(Notice { amount: n as i32 })?;
        }
        let before = w.resource_json(Notice::NAME)?;
        assert!(w.publish_message(Notice { amount: 1 }).is_err());
        assert_eq!(before, w.resource_json(Notice::NAME)?);
        Ok(())
    });
    step(&mut e);
    edit(&mut e, |w| {
        w.acknowledge_messages::<Notice>(a, MAX_MESSAGES as u64)?;
        assert!(w.publish_message(Notice { amount: 1 }).is_err());
        assert!(w.unsubscribe_messages::<Notice>(b));
        w.publish_message(Notice { amount: 1 })?;
        Ok(())
    });
}
#[test]
fn publisher_order_never_changes_same_tick_delivery() {
    let mut b = builder();
    b.add_system(SystemDescriptor::new("aaa.publish"), |w, _| {
        w.publish_message(Notice { amount: 1 })?;
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 9).unwrap();
    let a = subscribe(&mut e, CHILD);
    step(&mut e);
    assert!(e.world().read_messages::<Notice>(a, 8).unwrap().is_empty());
    step(&mut e);
    assert_eq!(e.world().read_messages::<Notice>(a, 8).unwrap().len(), 1);
}
#[test]
fn invalid_payload_and_future_ack_leave_channel_unchanged() {
    let mut e = engine();
    let a = subscribe(&mut e, CHILD);
    edit(&mut e, |w| {
        let before = w.resource_json(Notice::NAME)?;
        assert!(w.publish_message(Notice { amount: -1 }).is_err());
        assert!(w.acknowledge_messages::<Notice>(a, 1).is_err());
        assert_eq!(before, w.resource_json(Notice::NAME)?);
        Ok(())
    });
}
#[test]
fn query_detects_mutation_removal_and_same_uuid_recreation() {
    let mut e = engine();
    let q = RuntimeQuery {
        all: vec!["engine.transform3d@1".into()],
        without: vec!["engine.activation@1".into()],
        ..Default::default()
    };
    let before = e.world().observe_query(q).unwrap();
    edit(&mut e, |w| {
        w.get_mut::<Transform>(ROOT).unwrap().translation[1] = 3.;
        w.despawn(OTHER)?;
        w.spawn(OTHER, entity(None, -3.))?;
        w.set_entity_active(CHILD, true)?;
        Ok(())
    });
    let delta = e.world().query_changes(&before).unwrap();
    assert_eq!(delta.changed, vec![ROOT, OTHER]);
    assert_eq!(delta.removed, vec![CHILD]);
    let saved = serde_json::from_value(json!(before)).unwrap();
    let restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    assert_eq!(delta, restored.world().query_changes(&saved).unwrap());
}
#[test]
fn reparent_cycle_and_shear_reject_atomically() {
    let mut e = engine();
    edit(&mut e, |w| {
        let before = w.scene()?;
        assert!(
            w.reparent(ROOT, Some(CHILD), ReparentMode::KeepWorld)
                .is_err()
        );
        assert_eq!(before, w.scene()?);
        w.get_mut::<Transform>(OTHER).unwrap().scale = [2., 1., 1.];
        w.get_mut::<Transform>(CHILD).unwrap().rotation =
            glam::Quat::from_rotation_z(0.5).to_array();
        let before = w.scene()?;
        assert!(
            w.reparent(CHILD, Some(OTHER), ReparentMode::KeepWorld)
                .is_err()
        );
        assert_eq!(before, w.scene()?);
        Ok(())
    });
}
#[test]
fn domain_zero_scale_and_owned_processing_freeze_independently() {
    let mut e = engine();
    edit(&mut e, |w| {
        w.set_domain_scale("ui", 0)?;
        w.set_entity_active(ROOT, false)?;
        Ok(())
    });
    step(&mut e);
    let c = e.world().resource::<Counts>().unwrap();
    assert_eq!((c.game, c.independent, c.owned), (1, 0, 0));
    e.set_player_paused(true).unwrap();
    assert!(!e.needs_paused_steps());
}
#[test]
fn missing_domain_is_rejected_at_build() {
    let mut b = builder();
    b.add_system(
        SystemDescriptor::new("bad").in_domain("missing", ProcessMode::Always),
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(b.build(scene(), 9).is_err());
}
#[test]
fn subscription_expiry_and_pause_do_not_block_other_readers() {
    let mut e = engine();
    let a = subscribe(&mut e, CHILD);
    let b = subscribe(&mut e, OTHER);
    edit(&mut e, |w| {
        w.set_entity_active(ROOT, false)?;
        w.publish_message(Notice { amount: 2 })?;
        Ok(())
    });
    step(&mut e);
    assert_eq!(e.world().read_messages::<Notice>(b, 8).unwrap().len(), 1);
    edit(&mut e, |w| {
        w.despawn(ROOT)?;
        Ok(())
    });
    step(&mut e);
    assert!(e.world().read_messages::<Notice>(a, 8).is_err());
}
#[test]
fn malformed_message_retention_rejects_without_replacing_live_state() {
    let mut e = engine();
    subscribe(&mut e, CHILD);
    edit(&mut e, |w| {
        w.publish_message(Notice { amount: 1 })?;
        Ok(())
    });
    let before = e.checkpoint().unwrap();
    let mut bad = e.world().resource_json(Notice::NAME).unwrap();
    bad["messages"] = json!([]);
    assert!(
        e.replace_resources([(Notice::NAME.into(), bad)].into())
            .is_err()
    );
    assert_eq!(before, e.checkpoint().unwrap());
}
#[test]
fn no_subscribers_is_an_explicit_error() {
    let mut e = engine();
    edit(&mut e, |w| {
        assert!(w.publish_message(Notice { amount: 0 }).is_err());
        Ok(())
    });
}
#[test]
fn local_reparent_and_independent_paused_input_preserve_contract() {
    let mut e = engine();
    edit(&mut e, |w| w.reparent(CHILD, None, ReparentMode::KeepLocal));
    assert_eq!(
        e.world().get::<Transform>(CHILD).unwrap().translation[0],
        1.
    );
    e.set_player_paused(true).unwrap();
    e.advance(2, InputState::default()).unwrap();
    assert_eq!(e.tick(), 0);
    assert_eq!(e.world().resource::<Counts>().unwrap().paused, 2);
}

#[test]
fn domain_dt_uses_the_sampled_scale_and_local_pause_skips_callbacks() {
    let mut b = builder();
    b.register_resource("fixture.deltas@1", Vec::<f32>::new(), |_| Ok(()))
        .unwrap();
    b.add_system(
        SystemDescriptor::new("scaled").in_domain("game", ProcessMode::Gameplay),
        |w, context| {
            w.resource_mut::<Vec<f32>>().unwrap().push(context.dt);
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 9).unwrap();
    step(&mut e);
    edit(&mut e, |w| w.set_domain_scale("game", 2048));
    step(&mut e);
    edit(&mut e, |w| w.set_domain_paused("game", true));
    step(&mut e);
    e.set_player_paused(true).unwrap();
    step(&mut e);
    assert_eq!(
        e.world().resource::<Vec<f32>>().unwrap(),
        &vec![1. / 120., 1. / 30.]
    );
}
