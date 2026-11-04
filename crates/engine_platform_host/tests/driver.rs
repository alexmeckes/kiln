//! Driver rules outside the journal: `pump`, attach order, timers, id derivation, config
//! and consent plumbing, the request log and the port's notification kinds.
mod support;
use engine_platform::wire::*;
use engine_platform_host::port::ProviderEvent;
use engine_platform_host::{HostFact, Lifecycle};
use support::*;

fn kinds(rig: &Rig) -> Vec<String> {
    rig.lane_kinds()
}

/// The first show's reward, played through the whole ad: presented and rewarded.
fn show_ad(rig: &mut Rig) -> u64 {
    rig.step(&["ask_feast"]).unwrap();
    let request = rig.script.dispatches().last().expect("dispatch").id;
    rig.script.queue(ev::presented(request));
    rig.tick();
    request
}

#[test]
fn pump_journals_without_stepping() {
    let mut rig = Rig::attached(Platform::Ios);
    let id = show_ad(&mut rig);
    let unit = rig.script.dispatches()[0].params["unit_id"]
        .as_str()
        .unwrap()
        .to_owned();
    // The app leaves the foreground; the SDK still delivers the reward.
    rig.host
        .host_fact(HostFact::Lifecycle(Lifecycle::Background));
    rig.script.queue(ev::reward(id, &unit));
    rig.script.clear();
    let tick = rig.engine.tick();
    rig.pump();
    assert!(
        rig.script.calls().is_empty(),
        "pump calls no outbound provider method"
    );
    assert_eq!(rig.engine.tick(), tick);
    let journal = rig
        .journal_json()
        .expect("the reward is offered as a journal write");
    assert_eq!(journal["entries"].as_array().unwrap().len(), 1);
    assert_eq!(journal["entries"][0]["seq"], 1);
    // A second pump adds no entry and offers no write.
    rig.pump();
    assert!(rig.journal_json().is_none());
    // Not persisted yet: back in the foreground, nothing is injected.
    rig.host.host_fact(HostFact::Lifecycle(Lifecycle::Active));
    rig.tick();
    assert!(!kinds(&rig).contains(&"ads.reward".to_owned()));
    let version = rig.pending_write.take().unwrap();
    rig.host.journal_persisted(version);
    rig.tick();
    let grants: Vec<_> = rig
        .lane_messages()
        .into_iter()
        .filter(|m| m.message.kind() == HostKind::AdsReward)
        .collect();
    assert_eq!(
        grants.len(),
        1,
        "the first ACTIVE step injects the grant once"
    );
    assert_eq!(grants[0].seq, Some(1));
    rig.step(&["drain"]).unwrap();
    rig.ticks(2);
    assert_eq!(rig.coins(), 10);
    assert!(rig.lane_kinds().iter().all(|k| k != "ads.reward"));
}

#[test]
fn attach_order() {
    let mut rig = Rig::attached(Platform::Ios);
    // A purchase granted, committed and finished, whose `purchases.finished` the world has
    // not seen yet (the process died between the finish and its injection).
    rig.script.auto_finish(Some(FinishStatus::Ok));
    rig.script
        .queue(ev::purchase("1001", "com.fixture.coin_pack"));
    rig.pump();
    rig.persist();
    rig.ticks(2);
    rig.step(&["drain"]).unwrap();
    rig.commit(0);
    rig.pump();
    assert_eq!(rig.script.finishes().len(), 1);
    // The next session starts: queue order is the contract's attach order.
    rig.script.clear();
    rig.script
        .queue(ProviderEvent::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Authorized,
        }));
    rig.script
        .queue(ProviderEvent::ConsentInfo(Box::new(ev::consent_info(
            ConsentState::NotRequired,
            true,
        ))));
    rig.attach();
    let mut order = Vec::new();
    for _ in 0..4 {
        rig.tick();
        order.extend(rig.lane_kinds());
    }
    assert_eq!(
        order,
        [
            "host.session",
            "purchases.finished",
            "clock.sample",
            "host.environment",
            "notifications.status",
            "consent.status",
            "host.ready",
        ]
    );
    // The provider heard about the session before anything else.
    assert!(matches!(rig.script.calls()[0], Call::BeginSession(_)));
}
