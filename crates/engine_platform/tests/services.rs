//! Per-service semantics (PS-2b): facts, request parameters and results, `share.image`
//! ownership, remote config and experiments, and determinism.
#[path = "support/probe.rs"]
mod probe;
mod support;

use engine_core::{Engine, InputMessage, host_channels::HOST_ENTITY};
use engine_numeric::BigNum;
use engine_platform::state::{PlatformOwners, PlatformState, RequestId};
use engine_platform::wire::*;
use engine_platform::{PLATFORM_CHANNEL, api};
use probe::probe;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use support::*;
use uuid::Uuid;

fn raw(kind: &str, session: Uuid, data: Value) -> InputMessage {
    InputMessage {
        channel: PLATFORM_CHANNEL.into(),
        entity: HOST_ENTITY.into(),
        payload: json!({"v": 1, "session": session, "kind": kind, "data": data}),
    }
}
fn other_session() -> Uuid {
    Uuid::from_u128(0x5e55_9999)
}
fn outcome_of(value: Value) -> Outcome {
    serde_json::from_value(value).expect("outcome")
}
fn ready() -> Engine {
    let mut engine = probe::engine(fixture_manifest());
    open_session(&mut engine);
    engine
}
fn snapshot(revision: &str, values: Value, experiments: Value) -> HostMessage {
    HostMessage::RemoteConfigSnapshot(RemoteConfigSnapshot {
        revision: revision.into(),
        fetched_utc_ms: 1_790_000_000_000,
        source: ConfigSource::Network,
        values: serde_json::from_value::<BTreeMap<String, Value>>(values).expect("values"),
        experiments: serde_json::from_value(experiments).expect("experiments"),
    })
}
fn staged(engine: &Engine) -> &RemoteConfigSnapshot {
    platform(engine)
        .facts
        .remote_config
        .staged
        .as_ref()
        .expect("a staged snapshot")
}

// ------------------------------------------------------------ rejections

type Present = fn(&PlatformState) -> bool;

/// Malformed, oversize, stale-session and illegal-outcome cases of every service kind each
/// give the right receipt or error and never a fault.
#[test]
fn per_service_rejections() {
    fact_rejections();
    request_rejections();
}

/// For every fact kind: valid data lands, malformed data, an oversize envelope and a stale
/// session copy each leave a receipt and no fact, and none of them faults the step.
fn fact_rejections() {
    let cases: Vec<(&str, Value, Value, Present)> = vec![
        (
            "host.update",
            json!({"required": true, "recommended": true, "min_build": 9, "recommended_build": 12}),
            json!({"required": true, "recommended": true, "min_build": -1, "recommended_build": 12}),
            |s| s.facts.update.is_some(),
        ),
        (
            "host.environment",
            json!({"reduce_motion": true, "text_scale_percent": 150, "low_power": false}),
            json!({"reduce_motion": true, "text_scale_percent": 49, "low_power": false}),
            |s| s.facts.environment.is_some(),
        ),
        (
            "consent.status",
            json!({"regime": "gdpr", "consent": "obtained", "can_request_ads": true,
                "personalized_ads": "allowed", "analytics": "allowed", "crash": "allowed",
                "privacy_options_required": true, "att": "unsupported",
                "ads_policy": {"max_ad_content_rating": "T", "age_treatment": "teen"}}),
            json!({"regime": "mars", "consent": "obtained", "can_request_ads": true,
                "personalized_ads": "allowed", "analytics": "allowed", "crash": "allowed",
                "privacy_options_required": true, "att": "unsupported",
                "ads_policy": {"max_ad_content_rating": "T", "age_treatment": "teen"}}),
            |s| s.facts.consent.is_some(),
        ),
        (
            "notifications.status",
            json!({"authorization": "provisional"}),
            json!({"authorization": "maybe"}),
            |s| s.facts.notifications.authorization.is_some(),
        ),
        (
            "notifications.opened",
            json!({"key": "daily", "plan_revision": 3}),
            json!({"key": "Daily"}),
            |s| s.facts.notifications.opened.is_some(),
        ),
        (
            "remote_config.snapshot",
            json!({"revision": "r1", "fetched_utc_ms": 1, "source": "cache", "values": {}, "experiments": {}}),
            json!({"revision": "r".repeat(65), "fetched_utc_ms": 1, "source": "cache", "values": {}, "experiments": {}}),
            |s| s.facts.remote_config.staged.is_some(),
        ),
        (
            "cloud.status",
            json!({"available": false, "signed_in": false}),
            json!({"available": 1, "signed_in": false}),
            |s| s.facts.cloud.is_some(),
        ),
    ];
    for (kind, valid, malformed, present) in cases {
        let mut engine = ready();
        let attempts = [
            (raw(kind, SESSION, malformed), ReceiptCode::Malformed),
            (
                raw(kind, SESSION, {
                    let mut oversize = valid.clone();
                    oversize["pad"] = json!("x".repeat(20_000));
                    oversize
                }),
                ReceiptCode::Oversize,
            ),
            (
                raw(kind, other_session(), valid.clone()),
                ReceiptCode::StaleSession,
            ),
        ];
        for (message, expected) in attempts {
            step(&mut engine, vec![message], &[]);
            let receipt = last_receipt(&engine).expect("a receipt");
            assert_eq!(receipt.code, expected, "{kind}");
            if expected != ReceiptCode::Oversize {
                // An oversize envelope is refused before its kind is read.
                assert_eq!(receipt.kind, kind, "{kind} receipt kind");
            }
            assert!(!present(platform(&engine)), "{kind} stored a rejected fact");
        }
        let before = platform(&engine).receipts.ring.len();
        step(&mut engine, vec![raw(kind, SESSION, valid)], &[]);
        assert!(present(platform(&engine)), "{kind} valid fact was dropped");
        assert_eq!(platform(&engine).receipts.ring.len(), before, "{kind}");
    }
}

/// One legal terminal outcome per service request kind.
fn service_requests() -> Vec<(PlatformRequest, Outcome)> {
    use PlatformRequest as R;
    vec![
        (
            R::ConsentGather {},
            outcome_of(json!({"status": "completed", "consent": "obtained"})),
        ),
        (R::ConsentPrivacyOptions {}, Outcome::completed()),
        (
            R::TrackingAuthorize {},
            outcome_of(json!({"status": "completed", "att": "denied"})),
        ),
        (
            R::NotificationsAuthorize { provisional: true },
            outcome_of(json!({"status": "completed", "authorization": "provisional"})),
        ),
        (
            R::RemoteConfigFetch {},
            outcome_of(json!({"status": "completed", "changed": true})),
        ),
        (R::ReviewRequest {}, Outcome::completed()),
        (
            R::ShareImage {
                target: ShareTarget::UiRoot,
                width_px: 64,
                height_px: 2048,
                text: Some("Look".into()),
                url: Some("privacy_policy".into()),
            },
            outcome_of(json!({"status": "completed", "shared": true})),
        ),
        (
            R::PersistenceFlush {
                reason: "pause".into(),
            },
            outcome_of(json!({"status": "committed", "tick": 5})),
        ),
        (R::SystemOpenStorePage {}, Outcome::completed()),
        (
            R::CloudUpload {
                local_slot_revision: "l1".into(),
            },
            outcome_of(json!({"status": "committed", "remote_revision": "r2"})),
        ),
        (
            R::CloudDownload {
                remote_revision: "r2".into(),
                local_slot_revision: "l1".into(),
            },
            outcome_of(json!({"status": "completed", "preparation_hash": "abc"})),
        ),
        (
            R::CloudAdopt {
                preparation_hash: "abc".into(),
            },
            Outcome::completed(),
        ),
    ]
}

/// For every service request kind: a stale-session result and an illegal outcome are
/// receipts that leave the request pending, the legal outcome resolves it once, and
/// out-of-bounds parameters are refused at the API.
fn request_rejections() {
    let mut engine = ready();
    for (request, legal) in service_requests() {
        let name = request.kind().name();
        let id = probe(&mut engine, move |world| {
            let owner = world.entity_lifetime(OWNER).expect("owner entity");
            api::request(world, request, Some(&owner))
                .expect("request accepted")
                .0
        });
        assert!(record(&engine, id).unwrap().pending(), "{name}");

        let result = |outcome: &Outcome| HostMessage::RequestResult {
            request: id,
            outcome: outcome.clone(),
        };
        send(&mut engine, other_session(), &result(&legal));
        assert_eq!(
            last_receipt(&engine).unwrap().code,
            ReceiptCode::StaleSession,
            "{name}"
        );
        send(
            &mut engine,
            SESSION,
            &result(&Outcome::Closed { rewarded: true }),
        );
        let receipt = last_receipt(&engine).unwrap();
        assert_eq!(
            (receipt.code, receipt.kind.as_str()),
            (ReceiptCode::IllegalOutcome, name)
        );
        assert!(
            record(&engine, id).unwrap().pending(),
            "{name} resolved by garbage"
        );

        send(&mut engine, SESSION, &result(&legal));
        assert_eq!(outcome(&engine, id), Some(&legal), "{name}");
        // A second result finds no pending record.
        send(&mut engine, SESSION, &result(&legal));
        assert_eq!(
            last_receipt(&engine).unwrap().code,
            ReceiptCode::Orphan,
            "{name}"
        );
        let taken = probe(&mut engine, move |world| {
            api::take_result(world, RequestId(id))
        });
        assert_eq!(taken, Some(legal), "{name}");
    }
    assert!(platform(&engine).validate().is_ok());
}

#[test]
fn request_parameters_out_of_bounds_are_refused() {
    use PlatformRequest as R;
    let share = |width: u32, text: Option<String>, url: Option<&str>| R::ShareImage {
        target: ShareTarget::Camera,
        width_px: width,
        height_px: 64,
        text,
        url: url.map(String::from),
    };
    let mut engine = ready();
    let seen = probe(&mut engine, move |world| {
        let owner = world.entity_lifetime(OWNER).expect("owner entity");
        let mut ask = |request: R, owned: bool| {
            format!(
                "{:?}",
                api::request(world, request, owned.then_some(&owner)).map(|_| ())
            )
        };
        vec![
            ask(share(63, None, None), true),
            ask(share(2049, None, None), true),
            ask(share(64, Some("t".repeat(281)), None), true),
            ask(share(64, Some("\u{1F600}".repeat(71)), None), true),
            ask(share(64, None, Some("not_declared")), true),
            ask(share(64, None, None), false),
            ask(
                R::PersistenceFlush {
                    reason: "r".repeat(33),
                },
                false,
            ),
            ask(
                R::CloudUpload {
                    local_slot_revision: String::new(),
                },
                false,
            ),
            ask(
                R::CloudDownload {
                    remote_revision: "r".repeat(65),
                    local_slot_revision: "l".into(),
                },
                false,
            ),
            ask(
                R::CloudAdopt {
                    preparation_hash: "line\nbreak".into(),
                },
                false,
            ),
            ask(share(2048, Some("t".repeat(280)), Some("terms")), true),
        ]
    });
    let invalid = "Err(InvalidParameters)";
    assert_eq!(
        seen,
        [
            invalid,
            invalid,
            invalid,
            invalid,
            "Err(UnknownKey)",
            invalid,
            invalid,
            invalid,
            invalid,
            invalid,
            "Ok(())"
        ]
    );
    assert_eq!(platform(&engine).requests.records.len(), 1);
}

/// EI-351: `review.request` has only the `completed` status of its own.
#[test]
fn review_request_own_statuses_are_completed_only() {
    let descriptor = engine_platform::contract::contract_descriptor();
    let statuses = |kind: &str| {
        descriptor["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|request| request["kind"] == kind)
            .map(|request| request["statuses"].clone())
            .unwrap_or_else(|| panic!("{kind} is in the descriptor"))
    };
    assert_eq!(statuses("review.request"), json!(["completed"]));
    assert_eq!(statuses("tracking.authorize"), json!(["completed"]));
    assert_eq!(statuses("share.image"), json!(["completed", "failed"]));
    assert!(!outcome_legal(
        RequestKind::ReviewRequest,
        &Outcome::Failed {
            reason: FailReason::Internal
        }
    ));
}

// ------------------------------------------------------------- share.image

#[test]
fn share_image_owner_is_scene_local() {
    let mut engine = ready();
    let share = || PlatformRequest::ShareImage {
        target: ShareTarget::Camera,
        width_px: 512,
        height_px: 512,
        text: None,
        url: None,
    };
    let (unowned, id) = probe(&mut engine, move |world| {
        let owner = world.entity_lifetime(OWNER).expect("owner entity");
        (
            api::request(world, share(), None).map(|_| ()),
            api::request(world, share(), Some(&owner)).expect("owned").0,
        )
    });
    assert_eq!(
        unowned,
        Err(engine_platform::PlatformError::InvalidParameters)
    );
    assert!(record(&engine, id).unwrap().owned);
    // The entity reference lives in the scene companion, never in the session resource.
    let owners = engine.world().resource::<PlatformOwners>().unwrap();
    assert!(owners.owners.contains_key(&id));
    let session_json = serde_json::to_string(platform(&engine)).unwrap();
    assert!(
        !session_json.contains(OWNER),
        "session resource holds a scene entity id"
    );

    // A destination world starts with an empty companion: the owned record is abandoned at
    // its first boundary with `owner_left_scene`, and a late result is an orphan.
    probe(&mut engine, |world| {
        *world.resource_mut::<PlatformOwners>().unwrap() = PlatformOwners::default();
    });
    step(&mut engine, vec![], &[]);
    assert_eq!(outcome(&engine, id), Some(&Outcome::Abandoned));
    assert!(receipt_codes(&engine).contains(&ReceiptCode::OwnerLeftScene));
    assert!(!record(&engine, id).unwrap().owned);
    send(
        &mut engine,
        SESSION,
        &HostMessage::RequestResult {
            request: id,
            outcome: outcome_of(json!({"status": "completed"})),
        },
    );
    assert_eq!(last_receipt(&engine).unwrap().code, ReceiptCode::Orphan);
}

// ---------------------------------------------------------- host facts

#[test]
fn host_update_min_build_fact() {
    let mut engine = ready();
    let build = platform(&engine).session.as_ref().unwrap().info.build;
    assert_eq!(build, 7);
    let update = |required, min_build, recommended_build| HostUpdate {
        required,
        recommended: recommended_build > build,
        min_build,
        recommended_build,
    };
    assert!(platform(&engine).facts.update.is_none());

    // The session's build is below the live-ops minimum: the game sees `required`.
    send(
        &mut engine,
        SESSION,
        &HostMessage::Update(update(true, 9, 12)),
    );
    assert_eq!(platform(&engine).facts.update, Some(update(true, 9, 12)));
    // The next fact replaces it (a fetch lowered the minimum).
    send(
        &mut engine,
        SESSION,
        &HostMessage::Update(update(false, 5, 12)),
    );
    assert_eq!(platform(&engine).facts.update, Some(update(false, 5, 12)));
    // The save-facing state is untouched and a stale copy changes nothing.
    send(
        &mut engine,
        other_session(),
        &HostMessage::Update(update(true, 99, 99)),
    );
    assert_eq!(platform(&engine).facts.update, Some(update(false, 5, 12)));
    // 2^53 - 1 is the largest legal build; one more is malformed.
    let max = 9_007_199_254_740_991u64;
    send(
        &mut engine,
        SESSION,
        &HostMessage::Update(update(true, max, max)),
    );
    assert_eq!(platform(&engine).facts.update.unwrap().min_build, max);
    // (The kernel lane itself refuses such an integer, so the decoder is called directly.)
    let beyond = raw(
        "host.update",
        SESSION,
        json!({"required": true, "recommended": true, "min_build": max + 1, "recommended_build": 1}),
    );
    assert_eq!(
        engine_platform::wire::decode(&beyond).unwrap_err(),
        ReceiptCode::Malformed
    );

    // The attach delivers it again, so a new session clears it.
    send(
        &mut engine,
        other_session(),
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
    assert!(platform(&engine).facts.update.is_none());
}

#[test]
fn host_environment_bounds() {
    let mut engine = ready();
    let environment = |percent| HostEnvironment {
        reduce_motion: true,
        text_scale_percent: percent,
        low_power: true,
    };
    for percent in [50, 100, 400] {
        send(
            &mut engine,
            SESSION,
            &HostMessage::Environment(environment(percent)),
        );
        assert_eq!(
            platform(&engine).facts.environment,
            Some(environment(percent))
        );
    }
    for percent in [0u32, 49, 401, 65_536] {
        step(
            &mut engine,
            vec![raw(
                "host.environment",
                SESSION,
                json!({"reduce_motion": false, "text_scale_percent": percent, "low_power": false}),
            )],
            &[],
        );
        assert_eq!(
            last_receipt(&engine).unwrap().code,
            ReceiptCode::Malformed,
            "{percent}"
        );
        assert_eq!(
            platform(&engine).facts.environment,
            Some(environment(400)),
            "{percent}"
        );
    }
    send(
        &mut engine,
        other_session(),
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
    assert!(platform(&engine).facts.environment.is_none());
}

#[test]
fn notifications_opened_records_undeclared_keys() {
    let mut engine = ready();
    let opened = |key: &str| {
        HostMessage::NotificationsOpened(NotificationsOpened {
            key: key.into(),
            plan_revision: Some(2),
        })
    };
    send(&mut engine, SESSION, &opened("daily"));
    send(&mut engine, SESSION, &opened("daily"));
    let seen = platform(&engine)
        .facts
        .notifications
        .opened
        .clone()
        .unwrap();
    assert_eq!(
        (seen.key.as_str(), seen.plan_revision, seen.serial),
        ("daily", Some(2), 2)
    );
    // The key is not in any plan or channel; the game decides what it means.
    send(&mut engine, SESSION, &opened("mystery"));
    assert_eq!(
        platform(&engine)
            .facts
            .notifications
            .opened
            .as_ref()
            .unwrap()
            .serial,
        3
    );
    assert!(platform(&engine).validate().is_ok());
}

// ------------------------------------------------------- remote config

#[test]
fn remote_config_invalid_key_keeps_default() {
    let mut engine = ready();
    send(
        &mut engine,
        SESSION,
        &snapshot(
            "bad",
            json!({
                "reward_mult": 11,        // above its Int range
                "show_tips": "yes",       // wrong type
                "ad_cooldown": 100.5,     // above its Number range
                "theme": "neon",          // not in `allowed`
                "boost_cap": "1e31",      // above its Big range
                "mystery": 1              // undeclared
            }),
            json!({"offer_layout": "z", "ghost": "a"}),
        ),
    );
    let receipt = last_receipt(&engine).unwrap();
    assert_eq!(
        (receipt.kind.as_str(), receipt.code),
        ("remote_config.snapshot", ReceiptCode::ConfigInvalid)
    );
    assert!(
        receipt.detail.starts_with("8 invalid:"),
        "{}",
        receipt.detail
    );
    assert_eq!(
        platform(&engine).receipts.ring.len(),
        1,
        "one receipt per snapshot"
    );
    assert!(staged(&engine).values.is_empty() && staged(&engine).experiments.is_empty());
    assert!(platform(&engine).validate().is_ok());

    // Activated, every read is the manifest default.
    let defaults = |world: &mut engine_core::EngineWorld| {
        assert!(api::activate_staged_config(world));
        let config = api::config(world).unwrap();
        (
            config.int("reward_mult"),
            config.bool("show_tips"),
            config.number("ad_cooldown"),
            config.text("theme").map(String::from),
            config.big("boost_cap"),
            config.revision().map(String::from),
        )
    };
    let seen = probe(&mut engine, defaults);
    assert_eq!(
        seen,
        (
            Some(2),
            Some(true),
            Some(30.),
            Some("light".into()),
            Some(BigNum::from_u64(1_000_000)),
            Some("bad".into())
        )
    );

    // Only the invalid keys of a mixed snapshot fall back.
    send(
        &mut engine,
        SESSION,
        &snapshot(
            "mixed",
            json!({"reward_mult": 5, "show_tips": false, "ad_cooldown": 12.5, "theme": "dark",
                   "boost_cap": "2.5e20"}),
            json!({"offer_layout": "c"}),
        ),
    );
    assert_eq!(staged(&engine).values.len(), 5);
    let seen = probe(&mut engine, defaults);
    assert_eq!(
        seen,
        (
            Some(5),
            Some(false),
            Some(12.5),
            Some("dark".into()),
            BigNum::parse_lenient("2.5e20").ok(),
            Some("mixed".into())
        )
    );
    send(
        &mut engine,
        SESSION,
        &snapshot(
            "half",
            json!({"reward_mult": 0, "theme": "light", "boost_cap": "05"}),
            json!({}),
        ),
    );
    assert_eq!(staged(&engine).values.keys().collect::<Vec<_>>(), ["theme"]);
    assert!(
        last_receipt(&engine)
            .unwrap()
            .detail
            .starts_with("2 invalid: boost_cap,reward_mult")
    );

    // Wrong-typed and undeclared reads are `None`, never a coerced value.
    let reads = probe(&mut engine, |world| {
        let config = api::config(world).unwrap();
        (
            config.int("show_tips"),
            config.bool("reward_mult"),
            config.text("boost_cap").map(String::from),
            config.int("nope"),
        )
    });
    assert_eq!(reads, (None, None, None, None));
}

#[test]
fn explicit_activation_waits() {
    let mut engine = ready();
    let read = |engine: &mut Engine| {
        probe(engine, |world| {
            let config = api::config(world).unwrap();
            (
                config.revision().map(String::from),
                config.int("reward_mult"),
            )
        })
    };
    assert_eq!(read(&mut engine), (None, Some(2)));
    send(
        &mut engine,
        SESSION,
        &snapshot("r1", json!({"reward_mult": 4}), json!({})),
    );
    assert_eq!(staged(&engine).revision, "r1");
    assert!(platform(&engine).facts.remote_config.active.is_none());
    assert_eq!(
        read(&mut engine),
        (None, Some(2)),
        "staged values are not read"
    );

    assert!(probe(&mut engine, api::activate_staged_config));
    assert_eq!(read(&mut engine), (Some("r1".into()), Some(4)));
    assert!(platform(&engine).facts.remote_config.staged.is_none());
    assert!(
        !probe(&mut engine, api::activate_staged_config),
        "nothing staged"
    );

    // A newer snapshot stages beside the active one, which keeps serving until activation,
    // across a new session too.
    send(
        &mut engine,
        SESSION,
        &snapshot("r2", json!({"reward_mult": 7}), json!({})),
    );
    send(
        &mut engine,
        other_session(),
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
    assert_eq!(read(&mut engine), (Some("r1".into()), Some(4)));
    assert!(probe(&mut engine, api::activate_staged_config));
    assert_eq!(read(&mut engine), (Some("r2".into()), Some(7)));
}

#[test]
fn experiment_falls_back_to_default() {
    let mut engine = ready();
    let variant = |engine: &mut Engine, key: &'static str| {
        probe(engine, move |world| api::experiment(world, key).to_owned())
    };
    assert_eq!(variant(&mut engine, "offer_layout"), "a", "no snapshot");
    assert_eq!(variant(&mut engine, "undeclared"), "");

    send(
        &mut engine,
        SESSION,
        &snapshot("r1", json!({}), json!({"offer_layout": "c"})),
    );
    assert_eq!(
        variant(&mut engine, "offer_layout"),
        "a",
        "staged variants do not apply"
    );
    probe(&mut engine, api::activate_staged_config);
    assert_eq!(variant(&mut engine, "offer_layout"), "c");

    // A variant this build does not declare is dropped at admission (`config_invalid`) and
    // the experiment reads its default once that snapshot is active.
    send(
        &mut engine,
        SESSION,
        &snapshot("r2", json!({}), json!({"offer_layout": "removed"})),
    );
    assert_eq!(
        last_receipt(&engine).unwrap().code,
        ReceiptCode::ConfigInvalid
    );
    probe(&mut engine, api::activate_staged_config);
    assert_eq!(variant(&mut engine, "offer_layout"), "a");

    // A restored snapshot may predate the manifest: the read still falls back.
    probe(&mut engine, |world| {
        let state = world.resource_mut::<PlatformState>().unwrap();
        let active = state.facts.remote_config.active.as_mut().unwrap();
        active
            .experiments
            .insert("offer_layout".into(), "gone".into());
    });
    assert_eq!(variant(&mut engine, "offer_layout"), "a");
}

// ------------------------------------------------------------ determinism

/// A scripted lane through every service: facts, config staging and activation, effects
/// (valid and refused), desired state and receipts that become analytics events.
fn services_run() -> (Vec<String>, PlatformState) {
    let mut engine = probe::engine(fixture_manifest());
    let mut hashes = Vec::new();
    let mut mark = |engine: &Engine| hashes.push(state_hash(engine));
    open_session(&mut engine);
    mark(&engine);
    let facts = [
        HostMessage::Update(HostUpdate {
            required: true,
            recommended: true,
            min_build: 9,
            recommended_build: 12,
        }),
        HostMessage::Environment(HostEnvironment {
            reduce_motion: true,
            text_scale_percent: 120,
            low_power: false,
        }),
        HostMessage::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Authorized,
        }),
        HostMessage::NotificationsOpened(NotificationsOpened {
            key: "daily".into(),
            plan_revision: None,
        }),
        snapshot(
            "r1",
            json!({"reward_mult": 6, "theme": "neon", "boost_cap": "3e9"}),
            json!({"offer_layout": "b"}),
        ),
        HostMessage::RequestResult {
            request: 99,
            outcome: Outcome::Abandoned,
        },
    ];
    for fact in &facts {
        send(&mut engine, SESSION, fact);
        mark(&engine);
    }
    send(
        &mut engine,
        SESSION,
        &HostMessage::ClockSample(clock_sample(1_790_000_000_000, 1_000, Trust::Device)),
    );
    probe(&mut engine, |world| {
        api::activate_staged_config(world);
        let _ = api::emit(
            world,
            Effect::HapticsPlay {
                pattern: HapticPattern::NotifySuccess,
            },
        );
        let _ = api::emit(
            world,
            Effect::AnalyticsEvent {
                name: "level_up".into(),
                params: BTreeMap::from([
                    ("level".into(), json!(3)),
                    ("source".into(), json!("gift")),
                ]),
            },
        );
        let refused = api::emit(
            world,
            Effect::AnalyticsEvent {
                name: "level_up".into(),
                params: BTreeMap::from([("level".into(), json!("3"))]),
            },
        );
        assert!(refused.is_err());
        let now = api::now(world).unwrap().utc_ms;
        let plan = vec![PlanEntry {
            key: "daily".into(),
            fire: Fire::At { utc_ms: now + 1 },
            window_min: 0,
            channel: "offers".into(),
            title: "t".into(),
            body: "b".into(),
            thread: None,
        }];
        api::set_notification_plan(world, plan).unwrap();
        api::set_user_properties(world, BTreeMap::from([("tier".into(), "paid".into())])).unwrap();
    });
    mark(&engine);
    for _ in 0..5 {
        send(
            &mut engine,
            SESSION,
            &HostMessage::RequestResult {
                request: 98,
                outcome: Outcome::Abandoned,
            },
        );
        mark(&engine);
    }
    (hashes, platform(&engine).clone())
}

#[test]
fn twice_run_services_identical() {
    let (first, state) = services_run();
    let (second, again) = services_run();
    assert_eq!(first, second, "state hashes diverged");
    assert_eq!(state, again);
    assert_eq!(first.len(), 13);
    assert!(state.facts.remote_config.active.is_some());
    assert_eq!(state.desired.revision, 2);
    let events: Vec<_> = state
        .effects
        .entries
        .iter()
        .filter(|entry| matches!(entry.effect, Effect::PlatformReceipt { .. }))
        .collect();
    assert_eq!(events.len(), 1, "one orphan event, rate limited");
    assert!(state.validate().is_ok());
}
