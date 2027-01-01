//! Driver rules outside the journal: `pump`, attach order, timers, id derivation, config
//! and consent plumbing, the request log and the port's notification kinds.
mod support;
use engine_platform::durable::DurableView;
use engine_platform::wire::*;
use engine_platform_host::bindings::{Channel, Profile};
use engine_platform_host::port::{self, ProviderEvent};
use engine_platform_host::{HostFact, HostMode, Lifecycle};
use serde_json::json;
use std::collections::BTreeMap;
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

fn result_of(rig: &Rig, id: u64) -> Option<Outcome> {
    rig.fixture()
        .results
        .iter()
        .find(|(request, _)| *request == id)
        .map(|(_, outcome)| outcome.clone())
}

fn timeout() -> Outcome {
    Outcome::Failed {
        reason: FailReason::Timeout,
    }
}

#[test]
fn watchdog_times_out_after_120s_active() {
    let mut rig = Rig::attached(Platform::Ios);
    rig.step(&["restore"]).unwrap();
    let id = rig.script.dispatches().last().unwrap().id;
    // 119 s of ACTIVE time is not enough; 120 s is.
    rig.ms += 119_000;
    rig.ticks(2);
    assert_eq!(result_of(&rig, id), None);
    rig.ms += 1_100;
    rig.ticks(2);
    assert_eq!(result_of(&rig, id), Some(timeout()));

    // INACTIVE time does not count.
    rig.step(&["refresh_catalog"]).unwrap();
    let id = rig.script.dispatches().last().unwrap().id;
    rig.host.host_fact(HostFact::Lifecycle(Lifecycle::Inactive));
    rig.ms += 200_000;
    rig.host.host_fact(HostFact::Lifecycle(Lifecycle::Active));
    rig.tick();
    rig.ms += 119_000;
    rig.ticks(2);
    assert_eq!(
        result_of(&rig, id),
        None,
        "200 s inactive, then 119 s active"
    );
    rig.ms += 1_100;
    rig.ticks(2);
    assert_eq!(result_of(&rig, id), Some(timeout()));

    // OBSCURED time (an ad on screen) does not count either.
    rig.step(&["ask_feast"]).unwrap();
    let ad = rig.script.dispatches().last().unwrap().id;
    rig.script.queue(ev::presented(ad));
    rig.tick();
    rig.ms += 600_000;
    rig.ticks(2);
    assert_eq!(result_of(&rig, ad), None);
}

#[test]
fn neutral_step_when_paused() {
    let mut rig = Rig::attached(Platform::Ios);
    rig.engine.set_player_paused(true).unwrap();
    assert!(!rig.host.neutral_step_due(rig.ms + 16), "nothing is queued");
    rig.host
        .host_fact(HostFact::Clock(clock(1_790_000_200_000, 205_000)));
    let frame = rig.ms + 16;
    rig.host.pump(rig.engine.world(), frame).unwrap();
    assert!(rig.host.neutral_step_due(frame));
    // One neutral step per host frame: once the frame has stepped, no more.
    let tick = rig.engine.tick();
    rig.ms = frame;
    let mut input = engine_core::InputState::default();
    rig.host
        .before_step(rig.engine.world(), &mut input, frame)
        .unwrap();
    assert!(!rig.host.neutral_step_due(frame));
    assert_eq!(input.messages.len(), 1);
    rig.engine.step(input).unwrap();
    rig.host.after_step(rig.engine.world(), frame).unwrap();
    assert_eq!(rig.engine.tick(), tick, "the world stayed paused");
    assert!(!rig.host.neutral_step_due(frame + 16), "delivered");
    // Not while the app is not ACTIVE.
    rig.host
        .host_fact(HostFact::Clock(clock(1_790_000_300_000, 305_000)));
    rig.host
        .host_fact(HostFact::Lifecycle(Lifecycle::Background));
    assert!(!rig.host.neutral_step_due(frame + 32));
    rig.host.host_fact(HostFact::Lifecycle(Lifecycle::Active));
    assert!(rig.host.neutral_step_due(frame + 32));
}

#[test]
fn transaction_id_derivation() {
    use sha2::{Digest, Sha256};
    // StoreKit's decimal id is used as is.
    assert_eq!(
        engine_platform_host::transaction_id("2000000123456789"),
        "2000000123456789"
    );
    // A Play purchase token is longer than 128 bytes: "h:" plus the lowercase hex SHA-256.
    let token = "AbC-_".repeat(40);
    let hash: String = Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        engine_platform_host::transaction_id(&token),
        format!("h:{hash}")
    );
    // So is an id with a character outside [A-Za-z0-9._:-].
    let odd = "GPA.1234/5678";
    let hash: String = Sha256::digest(odd.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        engine_platform_host::transaction_id(odd),
        format!("h:{hash}")
    );
    // End to end: the simulation sees the derived id; the token stays host-side.
    let mut rig = Rig::attached(Platform::Android);
    let mut event = ev::transaction(&token, "coin_pack");
    event.original_store_transaction_id = Some("GPA.1234-5678".into());
    rig.script.queue(ProviderEvent::PurchasesTransaction(event));
    rig.pump();
    rig.persist();
    rig.tick();
    let granted = rig
        .carried
        .iter()
        .find_map(|m| match &m.message {
            HostMessage::PurchasesTransaction(t) => Some(t.transaction.clone()),
            _ => None,
        })
        .expect("a transaction was carried");
    assert_eq!(granted.id.len(), 66);
    assert!(granted.id.starts_with("h:"));
    assert_eq!(granted.original_id, "GPA.1234-5678");
    assert_eq!(granted.product.as_deref(), Some("coin_pack"));
    // A raw id up to 4,096 bytes is accepted (then hashed); 4,097 is rejected.
    let long = |n: usize| ev::purchase(&"x".repeat(n), "coin_pack");
    assert!(long(4096).to_bytes().len() < 64 * 1024);
    assert!(engine_platform_host::port::validate(&long(4096).to_bytes()).is_ok());
    assert!(engine_platform_host::port::validate(&long(4097).to_bytes()).is_err());
}

#[test]
fn remote_config_big_values_canonicalized() {
    let mut rig = Rig::attached(Platform::Ios);
    rig.script
        .queue(ProviderEvent::RemoteConfigValues(port::RemoteValues {
            refresh_id: None,
            source: ConfigSource::Network,
            fetched_utc_ms: 1_790_000_000_000,
            values: BTreeMap::from([
                ("boost_cap".to_owned(), json!("2.50e5")),
                ("reward_mult".to_owned(), json!(3)),
                ("undeclared".to_owned(), json!(1)),
                ("engine_exp_offer_layout".to_owned(), json!("b")),
                ("engine_min_build".to_owned(), json!(10)),
            ]),
        }));
    rig.tick();
    let snapshot = rig
        .carried
        .iter()
        .find_map(|m| match &m.message {
            HostMessage::RemoteConfigSnapshot(s) => Some(s.clone()),
            _ => None,
        })
        .expect("snapshot");
    assert_eq!(snapshot.values["boost_cap"], json!("250000"));
    assert_eq!(snapshot.values.len(), 2, "only declared keys travel");
    assert_eq!(snapshot.experiments["offer_layout"], "b");
    let expected = engine_platform_host::config_revision(&snapshot.values);
    assert_eq!(snapshot.revision, expected);
    assert_eq!(snapshot.revision.len(), 32);
    // The world admitted it: the staged snapshot carries the canonical Big text.
    let staged = &engine_platform::api::facts(rig.engine.world())
        .remote_config
        .staged;
    assert_eq!(
        staged.as_ref().unwrap().values["boost_cap"],
        json!("250000")
    );
}

/// A remote-config number outside the JS-safe range, or a live-ops build above 2^53 - 1,
/// is dropped with a host log line: the snapshot still travels and never blocks the lane
/// .
#[test]
fn unsafe_remote_config_numbers_never_block_the_lane() {
    let values = |entries: [(&str, serde_json::Value); 2]| {
        ProviderEvent::RemoteConfigValues(port::RemoteValues {
            refresh_id: None,
            source: ConfigSource::Network,
            fetched_utc_ms: 1_790_000_000_000,
            values: entries
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
        })
    };
    let mut rig = Rig::new(Platform::Ios);
    rig.script.queue(values([
        ("reward_mult", json!(1e300)),
        ("engine_recommended_build", json!(u64::MAX)),
    ]));
    rig.start();
    let carried = |rig: &Rig, kind: HostKind| rig.carried.iter().any(|m| m.message.kind() == kind);
    assert!(carried(&rig, HostKind::HostReady), "host.ready travels");
    assert!(carried(&rig, HostKind::RemoteConfigSnapshot));
    earn_reward(&mut rig);
    assert_eq!(rig.carried_rewards(), [1]);

    // Later in the same session: an integer one above the safe range.
    rig.script.queue(values([
        ("reward_mult", json!(9_007_199_254_740_992u64)),
        ("engine_min_build", json!(u64::MAX)),
    ]));
    rig.tick();
    earn_reward(&mut rig);
    assert_eq!(rig.carried_rewards(), [1, 2]);
    assert_eq!(rig.coins(), 20);
    assert!(!carried(&rig, HostKind::HostUpdate));
    assert!(rig.carried.iter().all(|m| match &m.message {
        HostMessage::RemoteConfigSnapshot(s) => !s.values.contains_key("reward_mult"),
        _ => true,
    }));
    assert_eq!(rig.host.live_ops(), &Default::default());
    let log = rig.host.host_log().join("\n");
    assert_eq!(
        log.matches("dropped remote config reward_mult").count(),
        2,
        "{log}"
    );
    assert!(
        log.contains("dropped remote config engine_min_build"),
        "{log}"
    );
    assert!(
        log.contains("dropped remote config engine_recommended_build"),
        "{log}"
    );
}

#[test]
fn consent_update_runs_at_every_attach() {
    let mut rig = Rig::attached(Platform::Ios);
    let count = |rig: &Rig| {
        rig.script
            .refreshes()
            .iter()
            .filter(|what| **what == port::RefreshWhat::ConsentInfo)
            .count()
    };
    assert_eq!(count(&rig), 1);
    rig.attach();
    assert_eq!(
        count(&rig),
        2,
        "the update runs at every attach, gather_on_launch or not"
    );
    // The update has not finished: nothing reports consent or readiness for 10 s.
    let ready_before = rig
        .carried
        .iter()
        .filter(|m| m.message.kind() == HostKind::HostReady)
        .count();
    rig.ticks(3);
    let still = rig
        .carried
        .iter()
        .filter(|m| m.message.kind() == HostKind::HostReady)
        .count();
    assert_eq!(still, ready_before, "not ready while the update is out");
    rig.wait(10_000);
    rig.ticks(3);
    let ready_after = rig
        .carried
        .iter()
        .filter(|m| m.message.kind() == HostKind::HostReady)
        .count();
    assert_eq!(ready_after, ready_before + 1);
    // The previous session's stored status applies: not required, so no regime.
    let status = rig.carried.iter().rev().find_map(|m| match &m.message {
        HostMessage::ConsentStatus(s) => Some(*s),
        _ => None,
    });
    assert_eq!(status.unwrap().regime, Regime::None);
    // Its later result is an ordinary update.
    let mut info = ev::consent_info(ConsentState::Obtained, true);
    info.tcf.gdpr_applies = Some(1);
    rig.script.queue(ProviderEvent::ConsentInfo(Box::new(info)));
    rig.ticks(2);
    assert_eq!(
        engine_platform::api::facts(rig.engine.world())
            .consent
            .unwrap()
            .regime,
        Regime::Gdpr
    );

    // With gather_on_launch the form follows the update and readiness waits for it.
    let mut gather = Rig::with(config(Platform::Ios), None, engine(true));
    gather
        .script
        .queue(ProviderEvent::ConsentInfo(Box::new(ev::consent_info(
            ConsentState::Required,
            false,
        ))));
    gather.attach();
    gather.ticks(3);
    assert!(
        gather
            .script
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Dispatch(r) if r.kind == "consent.gather"))
    );
    assert!(
        !gather
            .carried
            .iter()
            .any(|m| m.message.kind() == HostKind::HostReady)
    );
    let mut form = ev::consent_info(ConsentState::Obtained, true);
    form.trigger = port::ConsentTrigger::Form;
    gather
        .script
        .queue(ProviderEvent::ConsentInfo(Box::new(form)));
    gather.ticks(3);
    let kinds: Vec<_> = gather
        .carried
        .iter()
        .map(|m| m.message.kind().name())
        .collect();
    let status = kinds.iter().position(|k| *k == "consent.status").unwrap();
    let ready = kinds.iter().position(|k| *k == "host.ready").unwrap();
    assert!(
        status < ready,
        "consent.status is reported before host.ready: {kinds:?}"
    );
}

#[test]
fn android_resume_refreshes_purchases() {
    let refreshes = |rig: &Rig| rig.script.refreshes();
    for (platform, short_away) in [(Platform::Android, true), (Platform::Ios, false)] {
        let mut rig = Rig::attached(platform);
        rig.script.clear();
        // A short stay in the background (a bank app): Android queries again at once.
        rig.host
            .host_fact(HostFact::Lifecycle(Lifecycle::Background));
        rig.ms += 5_000;
        rig.host.host_fact(HostFact::Lifecycle(Lifecycle::Active));
        rig.tick();
        let got = refreshes(&rig);
        assert_eq!(
            got.contains(&port::RefreshWhat::Entitlements)
                && got.contains(&port::RefreshWhat::Unfinished),
            short_away,
            "{platform:?}: {got:?}"
        );
        assert!(
            !got.contains(&port::RefreshWhat::Catalog),
            "the catalog keeps the 60 s threshold"
        );
        assert!(
            got.contains(&port::RefreshWhat::ConsentInfo),
            "UMP's values are re-read at each resume"
        );
        // A minute away refreshes entitlements, unfinished transactions and the catalog.
        rig.script.clear();
        rig.host
            .host_fact(HostFact::Lifecycle(Lifecycle::Background));
        rig.ms += 61_000;
        rig.host.host_fact(HostFact::Lifecycle(Lifecycle::Active));
        rig.tick();
        let got = refreshes(&rig);
        for what in [
            port::RefreshWhat::Entitlements,
            port::RefreshWhat::Unfinished,
            port::RefreshWhat::Catalog,
        ] {
            assert!(got.contains(&what), "{platform:?}: {got:?}");
        }
    }
}

#[test]
fn request_log_flags_live_units() {
    // Dev builds and the lab and panel channels use published test units; internal and
    // store use live ones, and the lab report can prove it.
    for (profile, channel, test) in [
        (Profile::Dev, Channel::Store, true),
        (Profile::Release, Channel::Lab, true),
        (Profile::Release, Channel::Panel, true),
        (Profile::Release, Channel::Internal, false),
        (Profile::Release, Channel::Store, false),
    ] {
        let mut cfg = config(Platform::Android);
        cfg.profile = profile;
        cfg.channel = channel;
        let mut rig = Rig::with(cfg, None, engine(false));
        rig.start();
        rig.step(&["ask_feast"]).unwrap();
        let log = rig.host.request_log();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].kind, "ads.show");
        assert_eq!(log[0].placement.as_deref(), Some("feast"));
        assert_eq!(
            log[0].test_unit, test,
            "{profile:?} {channel:?}: {:?}",
            log[0]
        );
        let unit = log[0].unit_id.clone().unwrap();
        assert_eq!(unit.starts_with("ca-app-pub-3940256099942544/"), test);
    }
    // The log keeps the newest 256 dispatches.
    let mut rig = Rig::attached(Platform::Ios);
    for _ in 0..300 {
        rig.step(&["flush"]).unwrap();
        rig.script.queue(ev::result(
            rig.script.dispatches().last().unwrap().id,
            Outcome::Committed {
                tick: Some(1),
                remote_revision: None,
            },
        ));
        rig.tick();
    }
    assert_eq!(rig.host.request_log().len(), 256);
}

#[test]
fn notifications_status_port_kind() {
    let mut rig = Rig::attached(Platform::Ios);
    rig.script
        .queue(ProviderEvent::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Provisional,
        }));
    rig.ticks(2);
    assert_eq!(
        engine_platform::api::facts(rig.engine.world())
            .notifications
            .authorization,
        Some(NotifAuth::Provisional)
    );
    let good = br#"{"port":1,"type":"event","kind":"notifications.status","data":{"authorization":"authorized"}}"#;
    assert_eq!(
        port::validate(good).unwrap(),
        ProviderEvent::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Authorized
        })
    );
    for bad in [
        r#"{"port":1,"type":"event","kind":"notifications.status","data":{"authorization":"maybe"}}"#,
        r#"{"port":1,"type":"event","kind":"notifications.status","data":{}}"#,
        r#"{"port":1,"type":"event","kind":"notifications.status","data":{"authorization":"denied","extra":1}}"#,
        r#"{"port":1,"type":"event","kind":"notifications.status","data":[]}"#,
        r#"{"port":2,"type":"event","kind":"notifications.status","data":{"authorization":"denied"}}"#,
    ] {
        assert!(port::validate(bad.as_bytes()).is_err(), "{bad}");
    }
}

#[test]
fn notifications_opened_port_kind() {
    let mut rig = Rig::attached(Platform::Ios);
    rig.script
        .queue(ProviderEvent::NotificationsOpened(NotificationsOpened {
            key: "daily".into(),
            plan_revision: Some(4),
        }));
    rig.ticks(2);
    let opened = engine_platform::api::facts(rig.engine.world())
        .notifications
        .opened
        .clone()
        .unwrap();
    assert_eq!(
        (opened.key.as_str(), opened.plan_revision),
        ("daily", Some(4))
    );
    let good = br#"{"port":1,"type":"event","kind":"notifications.opened","data":{"key":"daily"}}"#;
    assert_eq!(
        port::validate(good).unwrap(),
        ProviderEvent::NotificationsOpened(NotificationsOpened {
            key: "daily".into(),
            plan_revision: None
        })
    );
    for bad in [
        r#"{"port":1,"type":"event","kind":"notifications.opened","data":{}}"#,
        r#"{"port":1,"type":"event","kind":"notifications.opened","data":{"key":"Not A Key"}}"#,
        r#"{"port":1,"type":"event","kind":"notifications.opened","data":{"key":"a_very_long_key_a_very_long_key_a_very_long_key_a_very_long"}}"#,
        r#"{"port":1,"type":"event","kind":"notifications.opened","data":{"key":"daily","plan_revision":9007199254740992}}"#,
        r#"{"port":1,"type":"event","kind":"notifications.opened","data":{"key":"daily","plan_revision":-1}}"#,
        r#"{"port":1,"type":"event","kind":"notifications.opened","data":{"key":"daily","key":"other"}}"#,
    ] {
        assert!(port::validate(bad.as_bytes()).is_err(), "{bad}");
    }
}

const PORT_GOLDENS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../hosts/modules/notifications.local/android/port-golden/"
);

#[test]
fn notifications_local_port_goldens() {
    let read = |name: &str| std::fs::read(format!("{PORT_GOLDENS}{name}")).expect(name);
    assert_eq!(
        port::validate(&read("status.json")).unwrap(),
        ProviderEvent::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Authorized
        })
    );
    let mut outcome = Outcome::completed();
    if let Outcome::Completed { authorization, .. } = &mut outcome {
        *authorization = Some(NotifAuth::Authorized);
    }
    assert_eq!(
        port::validate(&read("result.json")).unwrap(),
        ProviderEvent::Result(port::ResultEvent { id: 7, outcome })
    );
    assert_eq!(
        port::validate(&read("opened.json")).unwrap(),
        ProviderEvent::NotificationsOpened(NotificationsOpened {
            key: "daily".into(),
            plan_revision: Some(3)
        })
    );
}

#[test]
fn notification_channels_carry_importance() {
    let rig = Rig::attached(Platform::Ios);
    let begin = rig
        .script
        .calls()
        .into_iter()
        .find_map(|call| match call {
            Call::BeginSession(begin) => Some(begin),
            _ => None,
        })
        .expect("begin_session");
    assert_eq!(
        begin.services[&Service::Notifications].config,
        json!({"channels":{"reminders":{"name":"Reminders","importance":"default"}}})
    );
}

fn opened(key: &str) -> ProviderEvent {
    ProviderEvent::NotificationsOpened(NotificationsOpened {
        key: key.into(),
        plan_revision: Some(1),
    })
}

#[test]
fn opened_follows_the_session() {
    let mut rig = Rig::new(Platform::Ios);
    rig.begin();
    rig.script.queue(opened("daily"));
    rig.script.queue(opened("weekly"));
    rig.tick();
    assert_eq!(
        rig.lane_kinds()[..3],
        [
            "host.session",
            "notifications.opened",
            "notifications.opened"
        ]
    );
    let keys: Vec<String> = rig.lane_messages()[1..3]
        .iter()
        .map(|m| match &m.message {
            HostMessage::NotificationsOpened(o) => o.key.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(keys, ["daily", "weekly"]);
    // Once the session was delivered, a tap takes its turn at the end.
    rig.settle();
    rig.script
        .queue(ProviderEvent::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Authorized,
        }));
    rig.script.queue(opened("daily"));
    rig.tick();
    assert_eq!(
        rig.lane_kinds(),
        ["notifications.status", "notifications.opened"]
    );
}

#[test]
fn opened_survives_a_reattach_before_the_first_step() {
    let mut rig = Rig::new(Platform::Ios);
    rig.begin();
    rig.script.queue(opened("daily"));
    rig.pump();
    rig.attach();
    rig.tick();
    let lane = rig.lane_messages();
    assert_eq!(
        rig.lane_kinds()[..2],
        ["host.session", "notifications.opened"]
    );
    assert_eq!(lane[1].session, lane[0].session);
    rig.settle();
    let delivered = rig
        .carried
        .iter()
        .filter(|m| m.message.kind() == HostKind::NotificationsOpened)
        .count();
    assert_eq!(delivered, 1);
}

#[test]
fn replay_mode_never_dispatches() {
    let mut cfg = config(Platform::Ios);
    cfg.mode = HostMode::Replay;
    // The tape's first frames: `host.session` (and a floor), then `host.ready`, so the
    // world is in a session and its requests are live.
    let mut engine = engine_with_mark(uuid::Uuid::from_u128(0xabc), 1);
    engine
        .step(engine_core::InputState {
            actions: BTreeMap::new(),
            messages: vec![
                HostMessage::Ready(Empty {}).to_input_message(uuid::Uuid::from_u128(0xfeed), None),
            ],
        })
        .expect("ready");
    let mut rig = Rig::with(cfg, None, engine);
    assert!(rig.view().session().is_some() && rig.view().ready());
    rig.script
        .queue(ev::purchase("7001", "com.fixture.coin_pack"));
    rig.attach();
    // The tape carries every platform message: the driver appends none, polls nothing and
    // never calls the provider, however much the world asks for.
    for actions in [
        &["ask_feast", "event_level", "plan"][..],
        &["buy_pack"],
        &[],
        &["restore"],
    ] {
        rig.step(actions).unwrap();
        assert!(rig.lane.is_empty());
    }
    assert!(rig.view().requests().next().is_some(), "the world asked");
    rig.host
        .host_fact(HostFact::Lifecycle(Lifecycle::Background));
    rig.host.suspend(rig.engine.world()).unwrap();
    rig.host.committed(&[(0, &DurableView::default())]).unwrap();
    rig.host.host_fact(HostFact::Lifecycle(Lifecycle::Active));
    rig.ticks(3);
    rig.host.pump(rig.engine.world(), rig.ms + 1).unwrap();
    assert!(rig.script.calls().is_empty(), "{:?}", rig.script.calls());
    assert_eq!(rig.script.polls(), 0);
    assert!(rig.host.request_log().is_empty());
}
