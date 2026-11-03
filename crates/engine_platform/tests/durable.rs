//! The durable section `engine.platform@1`: captured from the same world as the game's
//! progress, free of tick and boundary values, rebuilt by `seed`, within 256 KiB.
#[path = "support/grants.rs"]
mod grants;
#[path = "support/probe.rs"]
mod probe;
mod support;

use engine_core::progress::ProgressSave;
use engine_core::{Engine, EngineBuilder, InputState};
use engine_platform::durable::{
    DurableView, SECTION_NAME, Section, durable_view, section_of, validate,
};
use engine_platform::manifest::PlatformManifest;
use engine_platform::state::{
    Entitlement, Grant, Inbox, InboxEntry, InboxItem, Ledger, Mark, PlatformState,
    TransactionRecord,
};
use engine_platform::wire::*;
use grants::*;
use lanes::{Shape, shaped_manifest};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use support::*;
use uuid::Uuid;

fn section_value(save: &ProgressSave) -> &Value {
    assert_eq!(save.engine[SECTION_NAME].version, 1);
    &save.engine[SECTION_NAME].data
}
fn decoded(save: &ProgressSave) -> Section {
    serde_json::from_value(section_value(save).clone()).expect("section decodes")
}
/// The platform section as the world would capture it now.
fn section_now(engine: &Engine) -> Section {
    section_of(platform(engine), engine.tick())
}

#[test]
fn section_captured_from_same_world() {
    let mut engine = started(fixture_manifest());
    let mut seq = 0;
    for round in 1..=4u64 {
        // A grant of each kind, then the capture and the view in the same world.
        seq += 1;
        deliver(&mut engine, vec![reward(INSTANCE, seq)]);
        seq += 1;
        let id = format!("t{round}");
        deliver(
            &mut engine,
            vec![purchase(
                INSTANCE,
                seq,
                transaction(&id, Some("remove_wait")),
            )],
        );
        if round % 2 == 0 {
            deliver(&mut engine, vec![finished(&format!("t{}", round - 1))]);
        }
        let view = durable_view(engine.world()).expect("view");
        let save = save(&engine);
        let section = decoded(&save);
        // The view and the section are two projections of the one captured ledger.
        let marks: BTreeMap<Uuid, u64> = section
            .ledger
            .hwm
            .iter()
            .map(|(instance, mark)| (instance.parse().unwrap(), mark.seq))
            .collect();
        assert_eq!(view.instance_marks, marks);
        assert_eq!(view.instance_marks[&INSTANCE], seq);
        assert_eq!(view.finish_queue, section.ledger.finish_queue);
        let states: BTreeMap<String, TxState> = section
            .ledger
            .transactions
            .iter()
            .map(|(id, record)| (id.clone(), record.state))
            .collect();
        assert_eq!(view.transactions, states);
        assert_eq!(section, section_now(&engine));
        // The view is serde with stable names, so a host may persist it.
        let text = serde_json::to_string(&view).unwrap();
        assert!(text.contains("\"instance_marks\"") && text.contains("\"finish_queue\""));
        assert_eq!(serde_json::from_str::<DurableView>(&text).unwrap(), view);
        assert!(text.contains("\"transactions\""));
    }
    // A world without the plugin has no view.
    let bare = engine_core::EngineBuilder::new()
        .build(scene(), 1)
        .expect("bare engine");
    assert!(durable_view(bare.world()).is_none());
}

#[test]
fn reconstruct_at_tick_1e6_then_admit_once_more() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    send(
        &mut engine,
        SESSION,
        &HostMessage::ClockSample(clock_sample(1_790_000_000_000, 5_000, Trust::Network)),
    );
    deliver(
        &mut engine,
        vec![
            reward(INSTANCE, 1),
            purchase(INSTANCE, 2, transaction("t1", Some("remove_wait"))),
        ],
    );
    assert_eq!(credit(&mut engine).len(), 3);
    for _ in 0..10 {
        engine
            .advance(100_000, InputState::default())
            .expect("empty ticks");
    }
    assert!(engine.tick() >= 1_000_000);

    let save = save(&engine);
    let last_seen = decoded(&save).clock.last_seen.expect("last seen");
    assert!(last_seen.utc_ms > 1_790_000_000_000 + 16_000_000);
    // The section holds no tick: its bytes do not mention the clock of the old runtime.
    let mut fresh = restored(manifest.clone(), &save);

    // The fresh runtime validated at startup, starts at tick 0 and boundary 0 with every
    // transient field rebuilt, and carries the durable state over.
    assert_eq!(fresh.tick(), 0);
    let seeded = platform(&fresh);
    assert_eq!(seeded.boundary, 0);
    assert!(seeded.session.is_none() && !seeded.ready);
    assert!(seeded.requests.records.is_empty() && seeded.effects.entries.is_empty());
    assert_eq!(seeded.facts.clock.sample, None);
    assert_eq!(seeded.facts.clock.baseline, Some(last_seen));
    assert_eq!(seeded.ledger.admission_serial, 2);
    assert_eq!(coins(&fresh), 110);
    assert_eq!(grants::mark(&fresh, INSTANCE), Some(2));

    // A new session of the same install: nothing already granted is granted again, and
    // one more admission succeeds exactly once.
    open_session(&mut fresh);
    let receipts = deliver_receipts(
        &mut fresh,
        vec![
            reward(INSTANCE, 1),
            purchase(INSTANCE, 2, transaction("t1", Some("remove_wait"))),
            reward(INSTANCE, 3),
            reward(INSTANCE, 3),
        ],
    );
    assert_eq!(
        codes(&receipts),
        [
            ReceiptCode::Duplicate,
            ReceiptCode::Duplicate,
            ReceiptCode::Duplicate
        ]
    );
    assert_eq!(grants::mark(&fresh, INSTANCE), Some(3));
    assert_eq!(credit(&mut fresh).len(), 1);
    assert_eq!(coins(&fresh), 120);
    // Time away is measured from the durable `last_seen`.
    let away_utc = last_seen.utc_ms + 60_000;
    send(
        &mut fresh,
        SESSION,
        &HostMessage::ClockSample(ClockSample {
            boot: Some(Uuid::from_u128(0xb007_0002)),
            ..clock_sample(away_utc, 1_000, Trust::Device)
        }),
    );
    let away = platform(&fresh).facts.last_away.expect("time away");
    assert_eq!(
        (away.ms, away.basis),
        (60_000, engine_platform::clock::Basis::Wall)
    );
    // The reconstructed world captures a section of the same shape again.
    assert!(fresh.capture_progress("again").is_ok());
}

/// Every number in the section is a counter, a bound, a wall time or a serial. Run the
/// same history to two very different ticks and boundaries: the bytes are identical.
#[test]
fn section_has_no_tick_values() {
    let history = |idle: u32| {
        let mut engine = started(fixture_manifest());
        deliver(
            &mut engine,
            vec![
                reward(INSTANCE, 1),
                purchase(INSTANCE, 2, transaction("t1", Some("remove_wait"))),
                entitlements(false, 0, &[("remove_wait", EntState::Active)]),
                floor(Uuid::from_u128(0xa000_0000_0002), 4),
            ],
        );
        deliver(&mut engine, vec![finished("t1")]);
        engine
            .advance(idle, InputState::default())
            .expect("idle ticks");
        engine
    };
    let (short, long) = (history(1), history(20_000));
    assert_ne!(short.tick(), long.tick());
    assert_ne!(platform(&short).boundary, platform(&long).boundary);
    // The receipts hold boundaries and the clock holds ticks, but the section holds neither.
    assert!(platform(&long).receipts.ring.iter().any(|r| r.boundary > 1));
    let (a, b) = (save(&short), save(&long));
    assert_eq!(section_value(&a), section_value(&b));
    // By construction too: no key of the section is named for a tick or a boundary.
    fn keys(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    found.push(key.clone());
                    keys(inner, found);
                }
            }
            Value::Array(items) => items.iter().for_each(|inner| keys(inner, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    keys(section_value(&a), &mut found);
    assert!(!found.is_empty());
    assert!(
        found
            .iter()
            .all(|key| !key.contains("tick") && !key.contains("boundary"))
    );

    // With a clock sample the only thing that moves with the tick is the wall stamp
    // `last_seen`, extrapolated to the capture tick.
    let with_clock = |idle: u32| {
        let mut engine = history(1);
        send(
            &mut engine,
            SESSION,
            &HostMessage::ClockSample(clock_sample(1_790_000_000_000, 7_000, Trust::Device)),
        );
        engine
            .advance(idle, InputState::default())
            .expect("idle ticks");
        decoded(&save(&engine))
    };
    let (mut early, mut late) = (with_clock(60), with_clock(60 * 600));
    let (early_seen, late_seen) = (early.clock.last_seen.take(), late.clock.last_seen.take());
    assert_eq!(early, late);
    assert_eq!(
        late_seen.unwrap().utc_ms - early_seen.unwrap().utc_ms,
        (60 * 600 - 60) * 1000 / 60
    );
}

/// The largest state the bounds allow, injected into a real world and captured through
/// `capture_progress` (which checks the section's size bound and validity).
#[test]
fn worst_case_section_fits_256_kib() {
    let shape = |products| Shape {
        products,
        placements: 32,
        config_keys: 128,
        experiments: 16,
        events: 1,
        params: 1,
        properties: 16,
        channels: 8,
        urls: 8,
    };
    let products = (1..=64)
        .rev()
        .find(|products| shaped_manifest(shape(*products)).validate().is_ok())
        .expect("a manifest fits");
    let manifest = shaped_manifest(shape(products));
    let max = engine_platform::wire::MAX_INT;
    let id = |tag: char, n: usize| format!("{}{n:03}", tag.to_string().repeat(124));
    let key = |tag: char, n: usize| format!("{}{n:02}", tag.to_string().repeat(46));

    let snapshot = |config: &PlatformManifest| RemoteConfigSnapshot {
        revision: "f".repeat(64),
        fetched_utc_ms: max,
        source: ConfigSource::Network,
        values: config
            .remote_config
            .iter()
            .enumerate()
            .map(|(n, entry)| {
                let value = match n % 5 {
                    0 => json!(false),
                    1 => json!(1000),
                    2 => json!(-1.2345678901234567e-308),
                    3 => json!("alpha"),
                    _ => json!("9".repeat(37)),
                };
                (entry.key.clone(), value)
            })
            .collect(),
        experiments: config
            .experiments
            .iter()
            .map(|entry| (entry.key.clone(), "control".to_owned()))
            .collect(),
    };
    let mut section = Section {
        ledger: Ledger {
            admission_serial: max,
            hwm: (0..8u128)
                .map(|n| {
                    (
                        Uuid::from_u128(0xf000_0000 + n).to_string(),
                        Mark {
                            seq: max,
                            last_serial: max,
                        },
                    )
                })
                .collect(),
            transactions: (0..256)
                .map(|n| {
                    let revoked = n < 64;
                    (
                        id('a', n),
                        TransactionRecord {
                            product: Some(key('p', n % 64)),
                            kind: Some(engine_platform::manifest::ProductKind::AutoRenewable),
                            quantity: 10,
                            granted_serial: max,
                            state: if revoked {
                                TxState::Revoked
                            } else {
                                TxState::Withheld
                            },
                        },
                    )
                })
                .collect(),
            finish_queue: (0..64).map(|n| id('a', n)).collect(),
        },
        inbox: Inbox {
            serial: max,
            items: (0..64u64)
                .map(|n| InboxEntry {
                    serial: max - 63 + n,
                    item: InboxItem::Grant(Grant::Purchase {
                        product: key('p', n as usize),
                        product_kind: engine_platform::manifest::ProductKind::AutoRenewable,
                        quantity: 10,
                        transaction_id: id('b', n as usize),
                        request: Some(max),
                    }),
                })
                .collect(),
        },
        consent: Some(ConsentStatus {
            regime: Regime::UsState,
            consent: ConsentState::NotRequired,
            can_request_ads: true,
            personalized_ads: Personalized::Unknown,
            analytics: AllowDeny::Denied,
            crash: AllowDeny::Denied,
            privacy_options_required: true,
            att: AttStatus::NotDetermined,
            ads_policy: AdsPolicy {
                max_ad_content_rating: Rating::T,
                age_treatment: AgeTreatment::Unspecified,
            },
        }),
        sessions: max,
        ..Section::default()
    };
    section.entitlements.items = (0..64)
        .map(|n| {
            (
                key('e', n),
                Entitlement {
                    state: EntState::BillingRetry,
                    provisional_serial: Some(max),
                    as_of_utc_ms: max,
                    original_transaction_id: id('c', n),
                    expires_utc_ms: Some(max),
                    ownership: Ownership::FamilyShared,
                },
            )
        })
        .collect();
    section.remote_config.active = Some(snapshot(&manifest));
    section.remote_config.staged = Some(snapshot(&manifest));
    section.clock.last_seen = Some(engine_platform::clock::WallStamp {
        utc_ms: max,
        monotonic_ms: max,
        boot: Some(Uuid::from_u128(u128::MAX)),
        trust: Trust::Network,
    });
    section.clock.trusted_high_water_utc_ms = max;
    section.notifications.authorization = Some(NotifAuth::Provisional);

    let value = serde_json::to_value(&section).unwrap();
    validate(1, &value).expect("the maximal section is valid");
    let bytes = serde_json::to_vec(&value).unwrap().len();
    println!("worst-case section: {bytes} bytes");
    assert!(bytes <= 256 * 1024, "{bytes} bytes");
    assert!(
        bytes > 100 * 1024,
        "{bytes} bytes: the fixture should be near the worst case"
    );

    // Inject it into a real world: `capture_progress` enforces the registered bound.
    let mut engine = probe::engine(manifest);
    let seeded = engine_platform::durable::seed(&value).expect("seed");
    let state: PlatformState = serde_json::from_value(seeded).expect("seeded state decodes");
    probe::probe(&mut engine, move |world| {
        *world.resource_mut::<PlatformState>().unwrap() = state;
    });
    let save = save(&engine);
    let captured = serde_json::to_vec(section_value(&save)).unwrap().len();
    assert!(captured <= 256 * 1024, "{captured} bytes");
}

#[test]
fn progress_contract_required_for_monetization() {
    let build = |manifest: PlatformManifest, contract: bool| {
        let mut builder = EngineBuilder::new();
        if contract {
            builder
                .register_resource(
                    lanes::PROGRESS_RESOURCE,
                    lanes::FixtureProgress::default(),
                    |_| Ok(()),
                )
                .unwrap();
            builder
                .register_progress(lanes::progress_contract())
                .unwrap();
        }
        engine_platform::install(&mut builder, manifest).expect("install");
        builder.build(scene(), 1)
    };
    let error = |result: Result<Engine, String>| result.err().expect("the build must fail");

    // A product, or a rewarded placement, needs a progress contract.
    let manifest = fixture_manifest();
    assert!(error(build(manifest.clone(), false)).contains("platform_progress_contract_required"));
    let mut products_only = manifest.clone();
    products_only.placements.clear();
    assert!(error(build(products_only, false)).contains("platform_progress_contract_required"));
    let mut rewarded_only = manifest.clone();
    rewarded_only.products.clear();
    assert!(error(build(rewarded_only, false)).contains("platform_progress_contract_required"));
    build(manifest.clone(), true).expect("with a contract the build succeeds");

    // Nothing monetized (an interstitial placement does not grant), nothing required.
    let mut plain = manifest;
    plain.products.clear();
    plain.placements.retain(|p| p.format != AdFormat::Rewarded);
    build(plain, false).expect("no products and no rewarded placement");
}

#[test]
fn capture_prepare_seed_roundtrip() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    send(
        &mut engine,
        SESSION,
        &HostMessage::ClockSample(clock_sample(1_790_000_000_000, 5_000, Trust::Network)),
    );
    send(
        &mut engine,
        SESSION,
        &HostMessage::ConsentStatus(ConsentStatus {
            regime: Regime::Gdpr,
            consent: ConsentState::Obtained,
            can_request_ads: true,
            personalized_ads: Personalized::Allowed,
            analytics: AllowDeny::Allowed,
            crash: AllowDeny::Allowed,
            privacy_options_required: true,
            att: AttStatus::Authorized,
            ads_policy: AdsPolicy {
                max_ad_content_rating: Rating::G,
                age_treatment: AgeTreatment::Unspecified,
            },
        }),
    );
    send(
        &mut engine,
        SESSION,
        &HostMessage::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Authorized,
        }),
    );
    send(
        &mut engine,
        SESSION,
        &HostMessage::RemoteConfigSnapshot(RemoteConfigSnapshot {
            revision: "rev1".into(),
            fetched_utc_ms: 1_790_000_000_000,
            source: ConfigSource::Network,
            values: BTreeMap::from([("reward_mult".to_string(), json!(3))]),
            experiments: BTreeMap::from([("offer_layout".to_string(), "b".to_string())]),
        }),
    );
    let mut coins_tx = transaction("t2", Some("coin_pack"));
    coins_tx.quantity = 4;
    deliver(
        &mut engine,
        vec![
            reward(INSTANCE, 1),
            purchase(INSTANCE, 2, transaction("t1", Some("remove_wait"))),
            purchase(INSTANCE, 3, coins_tx),
            purchase(INSTANCE, 4, transaction("t3", None)),
        ],
    );
    deliver(&mut engine, vec![finished("t2")]);
    // Requests, effects, desired state, the catalog and availability stay out.
    let id = probe::probe(&mut engine, |world| {
        engine_platform::api::request(
            world,
            PlatformRequest::AdsShow {
                format: AdFormat::Rewarded,
                placement: "feast".into(),
            },
            None,
        )
        .expect("request")
    });
    assert!(record(&engine, id.0).is_some());
    send(
        &mut engine,
        SESSION,
        &HostMessage::AdsAvailability(AdsAvailability {
            format: AdFormat::Rewarded,
            placement: "feast".into(),
            ready: true,
        }),
    );
    engine
        .advance(300, InputState::default())
        .expect("ticks pass");

    // Capture, serialize like a slot file, read it back, prepare and seed.
    let save = save(&engine);
    assert_eq!(save.version, 2);
    let text = serde_json::to_string(&save).expect("save serializes");
    let read = ProgressSave::from_json(&text).expect("save reads back");
    assert_eq!(read, save);
    let fresh = restored(manifest, &read);

    let old = platform(&engine);
    let new = platform(&fresh);
    // The durable half is the same...
    assert_eq!(section_now(&fresh), section_now(&engine));
    assert_eq!(new.ledger, old.ledger);
    assert_eq!(new.entitlements, old.entitlements);
    assert_eq!(new.inbox, old.inbox);
    assert_eq!(new.facts.consent, old.facts.consent);
    assert_eq!(new.facts.remote_config, old.facts.remote_config);
    assert_eq!(
        new.facts.notifications.authorization,
        Some(NotifAuth::Authorized)
    );
    assert_eq!(new.facts.trusted_high_water_utc_ms, 1_790_000_000_000);
    assert_eq!(new.facts.lifecycle.sessions, 1);
    assert_eq!(coins(&fresh), coins(&engine));
    // ...and the transient half starts over as of boundary 0.
    assert_eq!(
        PlatformState {
            ledger: new.ledger.clone(),
            entitlements: new.entitlements.clone(),
            inbox: new.inbox.clone(),
            facts: engine_platform::state::Facts {
                consent: new.facts.consent,
                remote_config: new.facts.remote_config.clone(),
                trusted_high_water_utc_ms: new.facts.trusted_high_water_utc_ms,
                lifecycle: engine_platform::state::Lifecycle {
                    sessions: 1,
                    resumes: 0
                },
                notifications: engine_platform::state::NotificationFacts {
                    authorization: new.facts.notifications.authorization,
                    opened: None
                },
                clock: engine_platform::state::ClockFacts {
                    baseline: new.facts.clock.baseline,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        },
        *new
    );
    assert!(new.facts.clock.baseline.is_some());
    // The fresh world captures the very same section, so a save survives any number of
    // reconstructions.
    let again = self::save(&fresh);
    assert_eq!(section_value(&again), section_value(&save));
    // A section the build cannot read fails loudly instead of seeding garbage.
    let mut broken = decoded(&save);
    broken.ledger.finish_queue.push("not_in_the_ledger".into());
    assert!(validate(1, &serde_json::to_value(broken).unwrap()).is_err());
    assert!(validate(2, section_value(&save)).is_err());
}

/// EI-369: a save holding remote-config keys and an experiment that a game update dropped
/// still loads. The stale entries stay in the snapshots (durable data is never rewritten
/// by a build) but are inert: reads look up declared keys only.
#[test]
fn save_loads_after_update_drops_config_key_and_experiment() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    let snapshot = |revision: &str, values: Value, experiments: Value| {
        HostMessage::RemoteConfigSnapshot(RemoteConfigSnapshot {
            revision: revision.into(),
            fetched_utc_ms: 1_790_000_000_000,
            source: ConfigSource::Network,
            values: serde_json::from_value(values).unwrap(),
            experiments: serde_json::from_value(experiments).unwrap(),
        })
    };
    send(
        &mut engine,
        SESSION,
        &snapshot(
            "rev1",
            json!({"reward_mult": 3, "show_tips": false}),
            json!({"offer_layout": "b"}),
        ),
    );
    assert!(probe::probe(
        &mut engine,
        engine_platform::api::activate_staged_config
    ));
    send(
        &mut engine,
        SESSION,
        &snapshot(
            "rev2",
            json!({"reward_mult": 5, "theme": "dark"}),
            json!({"offer_layout": "c"}),
        ),
    );
    let old = platform(&engine).facts.remote_config.clone();
    assert!(
        old.active
            .as_ref()
            .unwrap()
            .values
            .contains_key("reward_mult")
    );
    assert!(
        old.staged
            .as_ref()
            .unwrap()
            .experiments
            .contains_key("offer_layout")
    );
    let save = save(&engine);

    // The update drops the key `reward_mult` and the experiment `offer_layout`.
    let mut updated = manifest;
    updated.remote_config.retain(|key| key.key != "reward_mult");
    updated.experiments.clear();
    let mut fresh = restored(updated, &save);
    engine_platform::state::validate_world(fresh.world()).expect("the world validates");
    assert_eq!(platform(&fresh).facts.remote_config, old);

    let reads = |engine: &mut Engine| {
        probe::probe(engine, |world| {
            let config = engine_platform::api::config(world).unwrap();
            (
                config.int("reward_mult"),
                config.bool("show_tips"),
                config.text("theme").map(String::from),
                engine_platform::api::experiment(world, "offer_layout").to_string(),
            )
        })
    };
    assert_eq!(
        reads(&mut fresh),
        (None, Some(false), Some("light".into()), String::new())
    );
    // The staged snapshot from the old build activates; its declared values apply.
    assert!(probe::probe(
        &mut fresh,
        engine_platform::api::activate_staged_config
    ));
    assert_eq!(
        reads(&mut fresh),
        (None, Some(true), Some("dark".into()), String::new())
    );
}
