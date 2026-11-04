//! The input lane never overflows (I11, D9): actions, then kernel messages, then the
//! platform batch, then UI adapter messages into whatever capacity remains.
mod support;
use engine_core::input_contexts::capture_reset_message;
use engine_core::{InputMessage, InputState};
use engine_platform::wire::*;
use engine_platform_host::host::budget::{Lane, MAX_PLATFORM_BYTES, Offer};
use engine_platform_host::port::ProviderEvent;
use serde_json::json;
use support::*;

/// 128 registered action names of 96 bytes each.
fn long_action(i: usize) -> String {
    format!("{:a<96}", format!("action_{i:03}_"))
}

/// A platform message with a payload of about `bytes` bytes: a remote-config snapshot
/// whose values fill it.
fn snapshot_of(session: uuid::Uuid, bytes: usize) -> InputMessage {
    let mut values = std::collections::BTreeMap::new();
    let mut n = 0;
    loop {
        values.insert(format!("cfg_{n:03}"), json!("0123456789"));
        n += 1;
        let snapshot = RemoteConfigSnapshot {
            revision: "r".repeat(32),
            fetched_utc_ms: 1,
            source: ConfigSource::Cache,
            values: values.clone(),
            experiments: Default::default(),
        };
        let message = HostMessage::RemoteConfigSnapshot(snapshot).to_input_message(session, None);
        if serde_json::to_vec(&message.payload).unwrap().len() >= bytes || n >= 128 {
            return message;
        }
    }
}

fn payload(message: &InputMessage) -> usize {
    serde_json::to_vec(&message.payload).unwrap().len()
}

#[test]
fn maximal_actions_reset_platform_and_ui_validate() {
    let mut builder = fixture_builder(false);
    for i in 0..128 {
        builder
            .register_action(&long_action(i), "A maximal action name", 0., 1.)
            .unwrap();
    }
    let mut engine = builder.build(scene(), 1).unwrap();

    // Logical actions: the worst case.
    let mut input = InputState::default();
    for i in 0..128 {
        input.actions.insert(long_action(i), 1.);
    }
    assert_eq!(input.actions.len(), 128);
    assert!(input.actions.keys().all(|name| name.len() == 96));
    // Kernel channel messages: the capture reset keeps its one slot.
    input.messages.push(capture_reset_message());
    input.validate().unwrap();

    // A full platform batch: 8 messages of about 2 KiB, 16 KiB in all.
    let session = uuid::Uuid::from_u128(0x5e55);
    let mut lane = Lane::new(&mut input, 8);
    let mut sizes = Vec::new();
    for _ in 0..8 {
        let message = snapshot_of(session, 2_040);
        sizes.push(payload(&message));
        assert_eq!(lane.offer(message), Offer::Taken);
    }
    assert_eq!(lane.appended(), 8);
    // A ninth message, or one past the payload bound, waits for the next step.
    assert_eq!(lane.offer(snapshot_of(session, 200)), Offer::Full);
    let total: usize = sizes.iter().sum();
    assert!(total <= MAX_PLATFORM_BYTES, "{total}");
    assert!(total > 15 * 1024, "the batch is close to 16 KiB: {total}");
    input.validate().unwrap();

    // Then a UI drag frame takes 23 messages / 40 KiB, capped by what remains: it asks
    // `InputState::validate` the way the adapters measure remaining capacity.
    let owner = OWNER.to_string();
    let mut ui_messages = 0;
    let mut ui_bytes = 0;
    while ui_messages < 23 && ui_bytes < 40 * 1024 {
        input.messages.push(InputMessage {
            channel: "game.ui_drag@1".into(),
            entity: owner.clone(),
            payload: json!({"x": ui_messages, "pad": "p".repeat(1_700)}),
        });
        if input.validate().is_err() {
            input.messages.pop();
            break;
        }
        ui_messages += 1;
        ui_bytes += serde_json::to_vec(&input.messages.last().unwrap().payload)
            .unwrap()
            .len();
    }
    assert!(
        ui_messages >= 10,
        "the UI frame gets what remains: {ui_messages}"
    );
    assert!(ui_bytes <= 40 * 1024);
    input.validate().unwrap();
    assert!(input.messages.len() <= 32);
    // The engine takes the whole frame.
    engine.step(input).unwrap();
}

#[test]
fn driver_batches_never_break_the_lane() {
    // A burst of facts is delivered 8 at a time, in order, and every lane validates.
    let mut rig = Rig::attached(Platform::Ios);
    for i in 0..40 {
        let authorization = if i % 2 == 0 {
            NotifAuth::Authorized
        } else {
            NotifAuth::Denied
        };
        rig.script
            .queue(ProviderEvent::NotificationsStatus(NotificationsStatus {
                authorization,
            }));
    }
    let mut delivered = 0;
    for _ in 0..8 {
        rig.tick();
        assert!(rig.lane.len() <= 8);
        let input = InputState {
            messages: rig.lane.clone(),
            ..InputState::default()
        };
        input.validate().unwrap();
        delivered += rig.lane.len();
    }
    assert_eq!(delivered, 40);
    // The driver respects what the caller already put in the lane: with 30 messages
    // present it adds at most 2.
    rig.script
        .queue(ProviderEvent::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Denied,
        }));
    rig.script
        .queue(ProviderEvent::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Authorized,
        }));
    rig.script
        .queue(ProviderEvent::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Denied,
        }));
    let mut input = InputState::default();
    for i in 0..30 {
        input.messages.push(InputMessage {
            channel: "game.other@1".into(),
            entity: OWNER.into(),
            payload: json!({"i": i}),
        });
    }
    rig.ms += 16;
    rig.host
        .before_step(rig.engine.world(), &mut input, rig.ms)
        .unwrap();
    assert_eq!(input.messages.len(), 32);
    input.validate().unwrap();
}

#[test]
fn self_invalid_message_is_never_and_leaves_the_lane_usable() {
    let session = uuid::Uuid::from_u128(7);
    let mut input = InputState::default();
    let mut lane = Lane::new(&mut input, 8);
    // A payload number outside the JS-safe range fails `InputState::validate` on its own.
    for bad in [
        json!(9_007_199_254_740_992u64),
        json!(1e300),
        json!([{ "n": -9_007_199_254_740_992i64 }]),
    ] {
        let mut message = snapshot_of(session, 0);
        message.payload["data"]["values"]["cfg_000"] = bad;
        assert_eq!(lane.offer(message), Offer::Never);
    }
    assert_eq!(lane.appended(), 0);
    assert_eq!(lane.offer(snapshot_of(session, 0)), Offer::Taken);
    assert_eq!(input.messages.len(), 1);
    input.validate().unwrap();

    // A valid message the rest of the input leaves no room for is still Full.
    let mut input = InputState {
        actions: Default::default(),
        messages: vec![snapshot_of(session, 0); 32],
    };
    let mut lane = Lane::new(&mut input, 8);
    assert_eq!(lane.offer(snapshot_of(session, 0)), Offer::Full);
}
