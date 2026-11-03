//! Effects: the per-step budget, the rate-limited receipt event and the emit-time
//! analytics schema check.
#[path = "support/probe.rs"]
mod probe;
mod support;

use engine_core::Engine;
use engine_platform::manifest::{AnalyticsEvent, AnalyticsParam, ParamType};
use engine_platform::state::{EffectEntry, PlatformState};
use engine_platform::wire::*;
use engine_platform::{PlatformError, api};
use probe::probe;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use support::*;
use uuid::Uuid;

fn haptic() -> Effect {
    Effect::HapticsPlay {
        pattern: HapticPattern::ImpactHeavy,
    }
}
fn event(name: &str, params: Value) -> Effect {
    Effect::AnalyticsEvent {
        name: name.into(),
        params: serde_json::from_value::<BTreeMap<String, Value>>(params).expect("params"),
    }
}
fn receipt_events(engine: &Engine) -> Vec<(String, ReceiptCode)> {
    platform(engine)
        .effects
        .entries
        .iter()
        .filter_map(|entry| match &entry.effect {
            Effect::PlatformReceipt { kind, code } => Some((kind.clone(), *code)),
            _ => None,
        })
        .collect()
}
fn orphan(engine: &mut Engine, session: Uuid, request: u64) {
    send(
        engine,
        session,
        &HostMessage::RequestResult {
            request,
            outcome: Outcome::Abandoned,
        },
    );
}

#[test]
fn effect_budget_32_per_step() {
    let mut engine = probe::engine(fixture_manifest());
    open_session(&mut engine);
    let results = probe(&mut engine, |world| {
        (0..40)
            .map(|_| api::emit(world, haptic()))
            .collect::<Vec<_>>()
    });
    let serials: Vec<u64> = results
        .iter()
        .take(32)
        .map(|r| *r.as_ref().unwrap())
        .collect();
    assert_eq!(serials, (1..=32).collect::<Vec<u64>>());
    assert!(
        results[32..]
            .iter()
            .all(|r| *r == Err(PlatformError::EffectBudget))
    );
    assert_eq!(platform(&engine).effects.entries.len(), 32);
    assert!(platform(&engine).validate().is_ok());

    // The budget resets with the next boundary; the log keeps the newest 128.
    for _ in 0..4 {
        let accepted = probe(&mut engine, |world| {
            (0..33)
                .filter(|_| api::emit(world, haptic()).is_ok())
                .count()
        });
        assert_eq!(accepted, 32);
    }
    let log = &platform(&engine).effects;
    assert_eq!((log.serial, log.entries.len()), (160, 128));
    assert_eq!(log.entries.first().unwrap().serial, 33);
    assert!(log.cursor_lost(10) && !log.cursor_lost(40));

    // Refused effects use no budget.
    let result = probe(&mut engine, |world| {
        let _ = api::emit(world, event("nope", json!({})));
        let _ = api::emit(
            world,
            Effect::SystemOpenUrl {
                url: "unknown".into(),
            },
        );
        (0..32)
            .filter(|_| api::emit(world, haptic()).is_ok())
            .count()
    });
    assert_eq!(result, 32);
}

#[test]
fn receipt_event_rate_limited() {
    let mut engine = probe::engine(fixture_manifest());
    open_session(&mut engine);
    // Codes that are not exactly-once anomalies are never forwarded.
    send(
        &mut engine,
        Uuid::from_u128(1),
        &HostMessage::Ready(Empty {}),
    );
    assert_eq!(
        last_receipt(&engine).unwrap().code,
        ReceiptCode::StaleSession
    );
    assert!(receipt_events(&engine).is_empty());

    // Three orphans, one event.
    for request in [90, 91, 92] {
        orphan(&mut engine, SESSION, request);
        assert_eq!(last_receipt(&engine).unwrap().code, ReceiptCode::Orphan);
    }
    assert_eq!(
        receipt_events(&engine),
        [("request.result".to_string(), ReceiptCode::Orphan)]
    );

    // A different code gets its own event: nine more installs evict the oldest mark.
    for n in 0..9u128 {
        let session = Uuid::from_u128(0x100 + n);
        let info = session_info(Uuid::from_u128(0x200 + n), &[]);
        send(&mut engine, session, &HostMessage::Session(info));
    }
    let events = receipt_events(&engine);
    assert_eq!(events.last().unwrap().1, ReceiptCode::InstanceEvicted);
    assert_eq!(
        events
            .iter()
            .filter(|(_, code)| *code == ReceiptCode::Orphan)
            .count(),
        1,
        "the session starts do not forward orphans again: {events:?}"
    );
}

#[test]
fn receipt_event_counters_reset_per_session_and_cap_at_16() {
    let mut engine = probe::engine(fixture_manifest());
    open_session(&mut engine);
    orphan(&mut engine, SESSION, 90);
    assert_eq!(receipt_events(&engine).len(), 1);

    // A new session resets the limit, so the same code is forwarded once more.
    let second = Uuid::from_u128(0x5e55_1012);
    send(
        &mut engine,
        second,
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
    assert!(platform(&engine).receipts.emitted.is_empty());
    orphan(&mut engine, second, 91);
    orphan(&mut engine, second, 92);
    assert_eq!(receipt_events(&engine).len(), 2);
    assert_eq!(platform(&engine).receipts.emitted, [ReceiptCode::Orphan]);

    // At 16 events in a session nothing more is forwarded, and nothing faults.
    probe(&mut engine, |world| {
        world
            .resource_mut::<PlatformState>()
            .unwrap()
            .receipts
            .emitted = vec![ReceiptCode::Duplicate; 16];
    });
    let before = platform(&engine).effects.serial;
    orphan(&mut engine, second, 93);
    assert_eq!(platform(&engine).effects.serial, before);
}

#[test]
fn analytics_schema_enforced() {
    let mut manifest = fixture_manifest();
    let param = |name: &str, ty| AnalyticsParam {
        name: name.into(),
        ty,
    };
    manifest.analytics.push(AnalyticsEvent {
        name: "kitchen_sink".into(),
        params: vec![
            param("flag", ParamType::Bool),
            param("count", ParamType::Int),
            param("ratio", ParamType::Number),
            param("note", ParamType::Text { max: 8 }),
            param("gold", ParamType::Big),
            param("kind", ParamType::Enum(vec!["a".into(), "b".into()])),
        ],
    });
    let mut engine = probe::engine(manifest);
    open_session(&mut engine);
    let max = 9_007_199_254_740_991i64;
    let long_name = "p".repeat(49);
    let cases: Vec<(&str, Effect, bool)> = vec![
        (
            "declared event",
            event("level_up", json!({"level": 5, "source": "ad"})),
            true,
        ),
        (
            "params may be omitted",
            event("level_up", json!({"level": 5})),
            true,
        ),
        (
            "all types",
            event(
                "kitchen_sink",
                json!({"flag": true, "count": -3, "ratio": 1.5, "note": "ok", "gold": "1.5e300", "kind": "b"}),
            ),
            true,
        ),
        (
            "Int upper edge",
            event("kitchen_sink", json!({"count": max})),
            true,
        ),
        (
            "Int lower edge",
            event("kitchen_sink", json!({"count": -max})),
            true,
        ),
        (
            "Int above 2^53 - 1",
            event("kitchen_sink", json!({"count": max + 1})),
            false,
        ),
        (
            "Int below -(2^53 - 1)",
            event("kitchen_sink", json!({"count": -max - 1})),
            false,
        ),
        (
            "Int as a float",
            event("kitchen_sink", json!({"count": 1.5})),
            false,
        ),
        (
            "Int as text",
            event("level_up", json!({"level": "5"})),
            false,
        ),
        (
            "Number upper edge",
            event("kitchen_sink", json!({"ratio": max as f64})),
            true,
        ),
        (
            "Number lower edge",
            event("kitchen_sink", json!({"ratio": -(max as f64)})),
            true,
        ),
        (
            "Number u64::MAX",
            event("kitchen_sink", json!({"ratio": u64::MAX})),
            false,
        ),
        (
            "Number 1e300",
            event("kitchen_sink", json!({"ratio": 1e300})),
            false,
        ),
        (
            "Number -1e300",
            event("kitchen_sink", json!({"ratio": -1e300})),
            false,
        ),
        (
            "Number as text",
            event("kitchen_sink", json!({"ratio": "1.5"})),
            false,
        ),
        (
            "Number null (NaN)",
            event("kitchen_sink", json!({"ratio": f64::NAN})),
            false,
        ),
        (
            "Bool as number",
            event("kitchen_sink", json!({"flag": 1})),
            false,
        ),
        (
            "Enum undeclared value",
            event("level_up", json!({"source": "mars"})),
            false,
        ),
        (
            "Text at its maximum in characters",
            event("kitchen_sink", json!({"note": "\u{e9}".repeat(8)})),
            true,
        ),
        (
            "Text one over",
            event("kitchen_sink", json!({"note": "x".repeat(9)})),
            false,
        ),
        (
            "Text control character",
            event("kitchen_sink", json!({"note": "a\nb"})),
            false,
        ),
        // EI-322: the validator bounds text at 256 bytes; the emit check must refuse first.
        (
            "Text of 400 bytes",
            event("kitchen_sink", json!({"note": "x".repeat(400)})),
            false,
        ),
        (
            "Big canonical integer",
            event("kitchen_sink", json!({"gold": "1000"})),
            true,
        ),
        (
            "Big zero",
            event("kitchen_sink", json!({"gold": "0"})),
            true,
        ),
        (
            "Big not canonical",
            event("kitchen_sink", json!({"gold": "1e3"})),
            false,
        ),
        (
            "Big with a plus",
            event("kitchen_sink", json!({"gold": "+5"})),
            false,
        ),
        (
            "Big negative",
            event("kitchen_sink", json!({"gold": "-5"})),
            false,
        ),
        (
            "Big as a number",
            event("kitchen_sink", json!({"gold": 5})),
            false,
        ),
        (
            "Big gibberish",
            event("kitchen_sink", json!({"gold": "lots"})),
            false,
        ),
        ("undeclared event", event("nope", json!({})), false),
        (
            "undeclared parameter",
            event("level_up", json!({"nope": 1})),
            false,
        ),
        // EI-322: the validator bounds a parameter name at 48 bytes.
        (
            "parameter name over 48 bytes",
            event("level_up", json!({ long_name.clone(): 1 })),
            false,
        ),
        (
            "event name over 40 bytes",
            event(&"e".repeat(41), json!({})),
            false,
        ),
        (
            "the reserved receipt event",
            Effect::PlatformReceipt {
                kind: "x".into(),
                code: ReceiptCode::Orphan,
            },
            false,
        ),
    ];
    let attempts: Vec<Effect> = cases.iter().map(|(_, effect, _)| effect.clone()).collect();
    // The budget is 32 per step; run the cases in batches of 16.
    let mut results = Vec::new();
    for batch in attempts.chunks(16) {
        let batch = batch.to_vec();
        results.extend(probe(&mut engine, move |world| {
            batch
                .into_iter()
                .map(|effect| api::emit(world, effect))
                .collect::<Vec<_>>()
        }));
    }
    let mut accepted = 0;
    for ((label, _, expected_ok), result) in cases.iter().zip(&results) {
        match (expected_ok, result) {
            (true, Ok(_)) => accepted += 1,
            (false, Err(PlatformError::SchemaViolation)) => {}
            other => panic!("{label}: {other:?}"),
        }
    }
    assert_eq!(platform(&engine).effects.entries.len(), accepted);
    // Nothing the check let through can fault the next validation.
    assert!(platform(&engine).validate().is_ok());
    step(&mut engine, vec![], &[]);

    // WEB-6 reads the log serialized: serial, tick and the tagged effect.
    let entry: &EffectEntry = platform(&engine).effects.entries.first().unwrap();
    assert_eq!(
        serde_json::to_value(entry).unwrap(),
        json!({"serial": 1, "tick": entry.tick, "effect": {
            "effect": "analytics.event", "name": "level_up", "params": {"level": 5, "source": "ad"}}})
    );

    // Haptics and URLs: the seven patterns and the declared keys only.
    let rest = probe(&mut engine, |world| {
        let mut out: Vec<Result<u64, PlatformError>> = HapticPattern::ALL
            .iter()
            .map(|pattern| api::emit(world, Effect::HapticsPlay { pattern: *pattern }))
            .collect();
        out.push(api::emit(
            world,
            Effect::SystemOpenUrl {
                url: "terms".into(),
            },
        ));
        out.push(api::emit(
            world,
            Effect::SystemOpenUrl {
                url: "support".into(),
            },
        ));
        out
    });
    assert_eq!(HapticPattern::ALL.len(), 7);
    assert!(rest[..8].iter().all(Result::is_ok));
    assert_eq!(rest[8], Err(PlatformError::UnknownKey));
}
