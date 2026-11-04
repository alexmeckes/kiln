//! Admission: determinism (I1), session install, stale sessions, requests without a host.
mod support;
use engine_platform::manifest::Activation;
use engine_platform::wire::*;
use serde_json::json;
use std::collections::BTreeMap;
use support::*;

#[test]
fn twice_run_admission_is_identical() {
    for seed in [7, 8] {
        let first = lanes::run(seed, 300);
        let second = lanes::run(seed, 300);
        assert!(first.errors.is_empty(), "{:?}", first.errors);
        assert_eq!(first.hashes.len(), 300);
        assert_eq!(
            first.hashes, second.hashes,
            "state hashes diverged, seed {seed}"
        );
        assert_eq!(first.checkpoint, second.checkpoint);
    }
    assert_ne!(lanes::run(7, 300).hashes, lanes::run(8, 300).hashes);
}

/// EI-370: the parity lanes must admit transactions, or the durable-section digest that
/// native and Wasm compare covers no ledger record, finish queue or revocation.
#[test]
fn parity_lanes_grant_transactions() {
    let runs: Vec<_> = lanes::PARITY_SEEDS
        .iter()
        .map(|seed| lanes::run(*seed, lanes::PARITY_STEPS).ledger)
        .collect();
    let count = |ledger: &serde_json::Value, state: &str| ledger[state].as_u64().unwrap();
    for ledger in &runs {
        let granted =
            count(ledger, "granted") + count(ledger, "finished") + count(ledger, "revoked");
        assert!(granted > 0, "a lane granted no transaction: {ledger}");
    }
    for state in ["finished", "revoked"] {
        assert!(
            runs.iter().any(|ledger| count(ledger, state) > 0),
            "no {state} entry"
        );
    }
}

#[test]
fn session_installs_and_upserts_mark() {
    let mut engine = engine(fixture_manifest());
    assert!(platform(&engine).session.is_none());
    open_session(&mut engine);
    let state = platform(&engine);
    let session = state.session.as_ref().expect("session installed");
    assert_eq!(session.session, SESSION);
    assert_eq!(session.info.instance, INSTANCE);
    assert!(!state.ready);
    assert_eq!(state.facts.lifecycle.sessions, 1);
    let mark = state.ledger.hwm[&INSTANCE.to_string()];
    assert_eq!(
        (mark.seq, mark.last_serial),
        (0, state.ledger.admission_serial)
    );

    send(&mut engine, SESSION, &HostMessage::Ready(Empty {}));
    assert!(platform(&engine).ready);
    // The same session again is a no-op: ready stays set, nothing is counted.
    open_session(&mut engine);
    assert!(platform(&engine).ready);
    assert_eq!(platform(&engine).facts.lifecycle.sessions, 1);

    // A new session clears `ready` and counts.
    let second = uuid::Uuid::from_u128(0x5e55_1012);
    send(
        &mut engine,
        second,
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
    assert!(!platform(&engine).ready);
    assert_eq!(platform(&engine).facts.lifecycle.sessions, 2);
    assert_eq!(platform(&engine).session.as_ref().unwrap().session, second);
}

#[test]
fn instance_marks_evict_the_least_recent_other_instance() {
    let mut engine = engine(fixture_manifest());
    for n in 0..9u128 {
        let session = uuid::Uuid::from_u128(0x100 + n);
        let instance = uuid::Uuid::from_u128(0x200 + n);
        send(
            &mut engine,
            session,
            &HostMessage::Session(session_info(instance, &[])),
        );
    }
    let state = platform(&engine);
    assert_eq!(state.ledger.hwm.len(), 8);
    assert!(
        state
            .ledger
            .hwm
            .contains_key(&uuid::Uuid::from_u128(0x208).to_string())
    );
    assert!(receipt_codes(&engine).contains(&ReceiptCode::InstanceEvicted));
}

#[test]
fn staged_config_activates_at_next_session_only_when_declared() {
    for (activation, expect_active) in [
        (Activation::Explicit, false),
        (Activation::NextSession, true),
    ] {
        let mut manifest = fixture_manifest();
        manifest.config_activation = activation;
        let mut engine = engine(manifest);
        open_session(&mut engine);
        let snapshot = RemoteConfigSnapshot {
            revision: "r1".into(),
            fetched_utc_ms: 1,
            source: ConfigSource::Network,
            values: BTreeMap::from([("reward_mult".to_string(), json!(4))]),
            experiments: BTreeMap::new(),
        };
        send(
            &mut engine,
            SESSION,
            &HostMessage::RemoteConfigSnapshot(snapshot),
        );
        assert!(platform(&engine).facts.remote_config.staged.is_some());
        assert!(platform(&engine).facts.remote_config.active.is_none());
        let next = uuid::Uuid::from_u128(0x5e55_1013);
        send(
            &mut engine,
            next,
            &HostMessage::Session(session_info(INSTANCE, &[])),
        );
        assert_eq!(
            platform(&engine).facts.remote_config.active.is_some(),
            expect_active
        );
    }
}

#[test]
fn stale_session_results_are_receipts() {
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    step(&mut engine, vec![], &["ask_ad"]);
    let id = engine.world().resource::<Driver>().unwrap().last;
    assert_eq!(id, 1);
    let other = uuid::Uuid::from_u128(0xdead);
    let result = HostMessage::RequestResult {
        request: id,
        outcome: Outcome::Closed { rewarded: true },
    };
    send(&mut engine, other, &result);
    assert_eq!(
        last_receipt(&engine).unwrap().code,
        ReceiptCode::StaleSession
    );
    assert!(
        record(&engine, id).unwrap().pending(),
        "a stale result resolves nothing"
    );
    // Every session-bound kind is fenced; facts from the stale session are not stored.
    send(
        &mut engine,
        other,
        &HostMessage::Update(HostUpdate {
            required: true,
            recommended: true,
            min_build: 9,
            recommended_build: 9,
        }),
    );
    assert_eq!(
        last_receipt(&engine).unwrap().code,
        ReceiptCode::StaleSession
    );
    assert!(platform(&engine).facts.update.is_none());
    // The current session's result resolves it, once.
    send(&mut engine, SESSION, &result);
    assert_eq!(
        outcome(&engine, id),
        Some(&Outcome::Closed { rewarded: true })
    );
    send(&mut engine, SESSION, &result);
    assert_eq!(last_receipt(&engine).unwrap().code, ReceiptCode::Orphan);
}

#[test]
fn pending_without_session_is_unsupported_no_host() {
    let mut engine = engine(fixture_manifest());
    step(&mut engine, vec![], &["ask_ad", "ask_flush"]);
    assert!(
        record(&engine, 1).unwrap().pending(),
        "the host gets one boundary"
    );
    step(&mut engine, vec![], &[]);
    for id in [1, 2] {
        assert_eq!(
            outcome(&engine, id),
            Some(&Outcome::unsupported(UnsupportedReason::NoHost))
        );
    }
}

#[test]
fn pending_with_an_unavailable_service_is_unsupported_with_its_reason() {
    let mut engine = engine(fixture_manifest());
    send(
        &mut engine,
        SESSION,
        &HostMessage::Session(session_info(INSTANCE, &[Service::Ads])),
    );
    step(&mut engine, vec![], &["ask_ad", "ask_restore", "ask_flush"]);
    step(&mut engine, vec![], &[]);
    assert_eq!(
        outcome(&engine, 1),
        Some(&Outcome::unsupported(UnsupportedReason::TestLab))
    );
    // Purchases are available and `persistence.flush` has no service: both stay pending.
    assert!(record(&engine, 2).unwrap().pending());
    assert!(record(&engine, 3).unwrap().pending());
}

#[test]
fn config_text_is_bounded_in_characters_without_faulting() {
    // EI-321: a string value over 256 characters is dropped with a receipt, and 256
    // four-byte characters (1,024 bytes) stay within the validator's bound.
    let mut manifest = fixture_manifest();
    manifest
        .remote_config
        .push(engine_platform::manifest::ConfigKey {
            key: "motd".into(),
            ty: engine_platform::manifest::ConfigType::Text {
                max_len: 256,
                allowed: None,
            },
            default: engine_platform::manifest::ConfigValue::Text("hi".into()),
        });
    let mut engine = engine(manifest);
    open_session(&mut engine);
    let snapshot = |revision: &str, text: String| RemoteConfigSnapshot {
        revision: revision.into(),
        fetched_utc_ms: 1,
        source: ConfigSource::Network,
        values: BTreeMap::from([
            ("motd".to_string(), json!(text)),
            ("reward_mult".to_string(), json!(4)),
        ]),
        experiments: BTreeMap::new(),
    };
    let staged_motd = |engine: &engine_core::Engine| {
        let staged = platform(engine)
            .facts
            .remote_config
            .staged
            .as_ref()
            .unwrap();
        assert_eq!(staged.values.get("reward_mult"), Some(&json!(4)));
        staged.values.get("motd").cloned()
    };

    send(
        &mut engine,
        SESSION,
        &HostMessage::RemoteConfigSnapshot(snapshot("r1", "x".repeat(300))),
    );
    assert_eq!(staged_motd(&engine), None);
    let receipt = last_receipt(&engine).unwrap();
    assert_eq!(
        (receipt.kind.as_str(), receipt.code),
        ("remote_config.snapshot", ReceiptCode::ConfigInvalid)
    );

    let wide = "\u{1F600}".repeat(256);
    assert_eq!(wide.len(), 1024);
    send(
        &mut engine,
        SESSION,
        &HostMessage::RemoteConfigSnapshot(snapshot("r2", wide.clone())),
    );
    assert_eq!(staged_motd(&engine), Some(json!(wide)));
    step(&mut engine, vec![], &[]);
}
