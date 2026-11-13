//! `bridge_decode` (MH-09a): hostile inbound port messages through `enqueue` and `pump`. Runs for
//! `ENGINE_FUZZ_SECS` (default 5) with a seeded xorshift mutator over one valid event of every
//! `port::EVENT_KINDS` entry. `cargo test ... -- native::mobile::services::fuzz --ignored`.
use super::port_provider::{MAX_QUEUE_BYTES, MAX_QUEUE_MESSAGES, lock};
use super::*;
use crate::native::mobile::ffi::EhCallbacks;
use engine_core::EngineBuilder;
use engine_model::Scene;
use engine_platform::manifest::PlatformManifest;
use engine_platform_host::port::{self, EVENT_KINDS, MAX_PORT_BYTES};
use std::collections::BTreeMap;

struct XorShift(u64);
impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// One valid inbound message of every kind (the SDK modules' port bridge shapes).
fn corpus() -> Vec<Value> {
    let unit = "ca-app-pub-3940256099942544/5224354917";
    let data = [
        (
            "capabilities",
            json!({"services": {"ads": {"available": true}, "cloud": {"available": true}}}),
        ),
        (
            "result",
            json!({"id": 7, "outcome": {"status": "failed", "reason": "no_fill"}}),
        ),
        ("ads.loaded", json!({"format": "rewarded", "unit_id": unit})),
        (
            "ads.load_failed",
            json!({"format": "rewarded", "unit_id": unit, "code": "no_fill"}),
        ),
        (
            "ads.expired",
            json!({"format": "rewarded", "unit_id": unit}),
        ),
        ("ads.presented", json!({"id": 3})),
        ("ads.show_failed", json!({"id": 3, "code": "internal"})),
        ("ads.impression", json!({"id": 3})),
        ("ads.clicked", json!({"id": 3})),
        ("ads.reward", json!({"id": 3, "unit_id": unit})),
        ("ads.dismissed", json!({"id": 3})),
        ("ads.surface_cleared", json!({"id": 3})),
        (
            "ads.paid",
            json!({"id": 3, "format": "rewarded", "unit_id": unit, "value_micros": 12_345,
                "currency": "USD", "precision": "estimated"}),
        ),
        (
            "consent.info",
            json!({"trigger": "form", "can_request_ads": true, "status": "obtained",
                "privacy_options_required": false, "form_available": true,
                "tcf": {"gdpr_applies": 1, "purpose_consents": "1111111111"},
                "gpp": {"sid": "7_8", "string": "DBABM~BVQqAAAAAgA.QA"}}),
        ),
        ("consent.form_dismissed", json!({"id": 4, "error": "e"})),
        ("tracking.status", json!({"att": "denied"})),
        (
            "purchases.transaction",
            json!({"request_id": 5, "store_transaction_id": "1000000123",
                "store_product": "com.fixture.coin_pack", "quantity": 1,
                "purchased_utc_ms": 1_790_000_000_000u64, "environment": "sandbox",
                "verification": "store_verified", "ownership": "purchased"}),
        ),
        (
            "purchases.entitlements",
            json!({"refresh_id": 1, "complete": true, "as_of_utc_ms": 5, "items": [
                {"store_product": "com.fixture.vip", "state": "active",
                 "original_store_transaction_id": "9", "expires_utc_ms": 10,
                 "ownership": "purchased"}]}),
        ),
        (
            "purchases.catalog",
            json!({"products": [{"store_product": "com.fixture.coin_pack", "available": true,
                "display_price": "$0.99", "currency": "USD", "price_micros": 990_000,
                "title": "Coins"}]}),
        ),
        (
            "purchases.finished",
            json!({"store_transaction_id": "1000000123", "status": "ok"}),
        ),
        (
            "purchases.finish_failed",
            json!({"store_transaction_id": "1000000123", "code": "ITEM_NOT_OWNED"}),
        ),
        (
            "remote_config.values",
            json!({"source": "network", "fetched_utc_ms": 9, "values": {"reward_mult": 3}}),
        ),
        (
            "notifications.status",
            json!({"authorization": "authorized"}),
        ),
        (
            "notifications.opened",
            json!({"key": "daily", "plan_revision": 2}),
        ),
    ];
    data.into_iter()
        .map(|(kind, data)| json!({"port": 1, "type": "event", "kind": kind, "data": data}))
        .collect()
}

/// A hostile value for a mutated field.
fn hostile(rng: &mut XorShift) -> Value {
    match rng.below(12) {
        0 => Value::Null,
        1 => json!(-1),
        2 => json!(9_007_199_254_740_992u64),
        3 => json!(u64::MAX),
        4 => json!(1.5e300),
        5 => json!(""),
        6 => json!("x".repeat(70_000)),
        7 => json!("\u{0}\u{1}control\u{7f}"),
        8 => json!([]),
        9 => json!({}),
        10 => json!(true),
        _ => json!(rng.next() as u32),
    }
}

/// Replace one value somewhere below `value`.
fn mutate_value(rng: &mut XorShift, value: &mut Value, depth: usize) {
    match value {
        Value::Object(map) if !map.is_empty() && depth < 4 => {
            let key = map
                .keys()
                .nth(rng.below(map.len()))
                .cloned()
                .unwrap_or_default();
            if rng.below(3) == 0 {
                map.insert(key, hostile(rng));
            } else if let Some(inner) = map.get_mut(&key) {
                mutate_value(rng, inner, depth + 1);
            }
        }
        Value::Array(items) if !items.is_empty() && depth < 4 => {
            let at = rng.below(items.len());
            mutate_value(rng, &mut items[at], depth + 1);
        }
        other => *other = hostile(rng),
    }
}

/// One mutated message: byte flips, truncation, duplicate keys, oversize strings, wrong types,
/// deep nesting or invalid UTF-8.
fn mutate(rng: &mut XorShift, base: &Value) -> Vec<u8> {
    let mut value = base.clone();
    match rng.below(8) {
        0 => {
            let mut bytes = serde_json::to_vec(&value).unwrap_or_default();
            for _ in 0..=rng.below(4) {
                let at = rng.below(bytes.len());
                bytes[at] ^= 1 << rng.below(8);
            }
            bytes
        }
        1 => {
            let mut bytes = serde_json::to_vec(&value).unwrap_or_default();
            bytes.truncate(rng.below(bytes.len()));
            bytes
        }
        2 => {
            let text = serde_json::to_string(&value).unwrap_or_default();
            let key = ["\"kind\":\"ads.reward\",", "\"port\":1,", "\"id\":9,"][rng.below(3)];
            format!("{{{key}{}", &text[1..]).into_bytes()
        }
        3 => {
            value["data"]["unit_id"] = json!("u".repeat(130 + rng.below(70_000)));
            serde_json::to_vec(&value).unwrap_or_default()
        }
        4 => {
            let mut nested = json!(1);
            for _ in 0..(32 + rng.below(300)) {
                nested = json!([nested]);
            }
            value["data"] = nested;
            serde_json::to_vec(&value).unwrap_or_default()
        }
        5 => {
            let mut bytes = serde_json::to_vec(&value).unwrap_or_default();
            let at = rng.below(bytes.len());
            bytes.insert(at, [0xff, 0xc3, 0x80][rng.below(3)]);
            bytes
        }
        _ => {
            mutate_value(rng, &mut value, 0);
            serde_json::to_vec(&value).unwrap_or_default()
        }
    }
}

#[test]
#[ignore]
fn bridge_decode() {
    let secs: u64 = std::env::var("ENGINE_FUZZ_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let seed: u64 = std::env::var("ENGINE_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos() as u64)
                | 1
        });
    println!("bridge_decode seed {seed}");
    let corpus = corpus();
    let kinds: Vec<&str> = corpus.iter().filter_map(|v| v["kind"].as_str()).collect();
    assert_eq!(kinds, EVENT_KINDS, "one corpus entry per inbound kind");
    for event in &corpus {
        let bytes = serde_json::to_vec(event).unwrap();
        assert!(port::validate(&bytes).is_ok(), "corpus entry {event}");
    }

    let dir = tempfile::tempdir().unwrap();
    let info = HostInfo {
        platform: EH_PLATFORM_ANDROID,
        device_class: 1,
        build: 7,
        app_version: "1.0.0".into(),
        os_version: "fuzz".into(),
        device_model: "fuzz".into(),
        locale: "en-US".into(),
        modules_json: r#"{"modules":[{"id":"all","version":"1","services":["ads","purchases","consent","analytics","remote_config","notifications","tracking"]}]}"#.into(),
        platform_json: None,
        previous_exit: None,
        entropy: Some([7; 16]),
    };
    let mut services = Services::new(dir.path(), &info).expect("services");
    let mut builder = EngineBuilder::new();
    engine_platform::install(&mut builder, PlatformManifest::default()).expect("install");
    let scene = Scene {
        schema_version: 1,
        id: "cb000000-0000-4000-8000-0000000000ee".into(),
        label: "Fuzz".into(),
        entities: BTreeMap::new(),
    };
    let engine = builder.build(scene, 1).expect("engine");
    let mut cb = Callbacks::new(EhCallbacks {
        user: std::ptr::null_mut(),
        log: None,
        fault: None,
        host_state: None,
        set_frame_rate: None,
        service_request: None,
        read_clock: None,
        wake: None,
    });
    services.attach(engine.world(), &mut cb).expect("attach");
    assert!(services.attached, "{:?}", services.error);
    services.lifecycle(Effective::Active);

    let mut rng = XorShift(seed);
    let deadline = Instant::now() + Duration::from_secs(secs);
    let (mut iterations, mut valid, mut queued, mut ms) = (0u64, 0u64, 0u64, 0u64);
    let accepted_before = lock(&services.bridge).counts.accepted;
    while Instant::now() < deadline {
        for _ in 0..=rng.below(32) {
            let base = &corpus[rng.below(corpus.len())];
            let bytes = mutate(&mut rng, base);
            iterations += 1;
            // The ABI admits 1..=64 KiB.
            if bytes.is_empty() || bytes.len() > MAX_PORT_BYTES {
                continue;
            }
            if let Ok(status) = services.enqueue(&bytes) {
                if status == EH_OK {
                    queued += 1;
                    valid += u64::from(port::validate(&bytes).is_ok());
                }
                let bridge = lock(&services.bridge);
                assert!(bridge.inbox.len() <= MAX_QUEUE_MESSAGES);
                assert!(bridge.inbox_bytes <= MAX_QUEUE_BYTES);
            }
        }
        ms += 16;
        services.pump(engine.world(), ms, &mut cb).expect("pump");
        assert!(
            lock(&services.bridge).inbox.is_empty(),
            "pump drains the queue"
        );
    }
    let counts = lock(&services.bridge).counts;
    assert_eq!(
        counts.accepted - accepted_before,
        valid,
        "the driver accepted exactly the events port::validate accepts"
    );
    assert_eq!(counts.accepted - accepted_before + counts.rejected, queued);
    println!("bridge_decode iterations {iterations} queued {queued} accepted {valid} seed {seed}");
}
