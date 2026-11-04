//! I9: `port::validate` never panics, whatever the provider sends.
mod support;
use engine_core::random::RandomStream;
use engine_platform::wire::*;
use engine_platform_host::port::{
    self, ConsentTrigger, EVENT_KINDS, LoadError, ProviderEvent, ShowId, validate,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use support::ev;

const CASES: usize = 10_000;

fn below(rng: &mut RandomStream, n: usize) -> usize {
    rng.below(NonZeroU32::new(n.max(1) as u32).unwrap()) as usize
}

/// One valid event of every inbound kind.
fn corpus() -> Vec<ProviderEvent> {
    let mut info = ev::consent_info(ConsentState::Obtained, true);
    info.trigger = ConsentTrigger::Form;
    info.tcf.gdpr_applies = Some(1);
    info.tcf.purpose_consents = Some("1111111111".into());
    info.gpp.sid = Some("7_8".into());
    info.gpp.string = Some("DBABM~BVQqAAAAAgA.QA".into());
    let unit = || port::AdUnit {
        format: AdFormat::Rewarded,
        unit_id: "ca-app-pub-3940256099942544/5224354917".into(),
    };
    vec![
        ProviderEvent::Capabilities(engine_platform_host::Capabilities::available(&[
            Service::Ads,
            Service::Purchases,
        ])),
        ev::result(
            7,
            Outcome::Failed {
                reason: FailReason::NoFill,
            },
        ),
        ProviderEvent::AdsLoaded(unit()),
        ProviderEvent::AdsLoadFailed(port::AdsLoadFailed {
            format: AdFormat::Rewarded,
            unit_id: "unit".into(),
            code: LoadError::NoFill,
        }),
        ProviderEvent::AdsExpired(unit()),
        ev::presented(3),
        ProviderEvent::AdsShowFailed(port::AdsShowFailed {
            id: 3,
            code: "internal".into(),
        }),
        ProviderEvent::AdsImpression(ShowId { id: 3 }),
        ProviderEvent::AdsClicked(ShowId { id: 3 }),
        ev::reward(3, "unit"),
        ev::dismissed(3),
        ev::surface_cleared(3),
        ProviderEvent::AdsPaid(port::AdsPaid {
            id: Some(3),
            format: AdFormat::Rewarded,
            unit_id: "unit".into(),
            value_micros: 12_345,
            currency: "USD".into(),
            precision: Precision::Estimated,
        }),
        ProviderEvent::ConsentInfo(Box::new(info)),
        ProviderEvent::ConsentFormDismissed(port::ConsentFormDismissed {
            id: 4,
            error: Some("e".into()),
        }),
        ProviderEvent::TrackingStatus(port::TrackingStatus {
            att: AttStatus::Denied,
        }),
        ev::purchase("1000000123", "com.fixture.coin_pack"),
        ProviderEvent::PurchasesEntitlements(port::StoreEntitlements {
            refresh_id: Some(1),
            complete: true,
            as_of_utc_ms: 5,
            items: vec![port::StoreEntitlement {
                store_product: "com.fixture.vip".into(),
                state: EntState::Active,
                original_store_transaction_id: "9".into(),
                expires_utc_ms: Some(10),
                ownership: Ownership::Purchased,
            }],
        }),
        ProviderEvent::PurchasesCatalog(port::StoreCatalog {
            products: vec![port::StoreCatalogProduct {
                store_product: "com.fixture.coin_pack".into(),
                available: true,
                display_price: "$0.99".into(),
                currency: "USD".into(),
                price_micros: 990_000,
                title: Some("Coins".into()),
            }],
        }),
        ev::finished("1000000123", FinishStatus::Ok),
        ev::finish_failed("1000000123", "ITEM_NOT_OWNED"),
        ProviderEvent::RemoteConfigValues(port::RemoteValues {
            refresh_id: None,
            source: ConfigSource::Network,
            fetched_utc_ms: 9,
            values: BTreeMap::from([("reward_mult".to_owned(), json!(3))]),
        }),
        ProviderEvent::NotificationsStatus(NotificationsStatus {
            authorization: NotifAuth::Authorized,
        }),
        ProviderEvent::NotificationsOpened(NotificationsOpened {
            key: "daily".into(),
            plan_revision: Some(2),
        }),
    ]
}

/// Replace a random value somewhere in `value` with something hostile.
fn mutate_value(rng: &mut RandomStream, value: &mut Value, depth: usize) {
    let hostile = |rng: &mut RandomStream| match below(rng, 14) {
        0 => Value::Null,
        1 => json!(-1),
        2 => json!(9_007_199_254_740_992u64),
        3 => json!(u64::MAX),
        4 => json!(1.5e300),
        5 => json!(""),
        6 => json!("x".repeat(70_000)),
        7 => json!("\u{0}\u{1}control\u{7f}"),
        8 => json!("héllo \u{1f600} wörld".repeat(40)),
        9 => json!([]),
        10 => json!({}),
        11 => json!([[[[[[[[[[1]]]]]]]]]]),
        12 => json!(true),
        _ => json!(rng.next_u32()),
    };
    match value {
        Value::Object(map) if !map.is_empty() && depth < 4 => {
            let keys: Vec<String> = map.keys().cloned().collect();
            let key = keys[below(rng, keys.len())].clone();
            match below(rng, 5) {
                0 => {
                    map.remove(&key);
                }
                1 => {
                    map.insert(format!("{key}_extra"), Value::Null);
                }
                2 => {
                    let replacement = hostile(rng);
                    map.insert(key, replacement);
                }
                _ => {
                    if let Some(inner) = map.get_mut(&key) {
                        mutate_value(rng, inner, depth + 1);
                    }
                }
            }
        }
        Value::Array(items) if !items.is_empty() && depth < 4 => {
            let at = below(rng, items.len());
            mutate_value(rng, &mut items[at], depth + 1);
        }
        other => *other = hostile(rng),
    }
}

fn mutate_bytes(rng: &mut RandomStream, bytes: &mut Vec<u8>) {
    for _ in 0..1 + below(rng, 4) {
        match below(rng, 5) {
            0 if !bytes.is_empty() => {
                let at = below(rng, bytes.len());
                bytes[at] ^= 1 << below(rng, 8);
            }
            1 if !bytes.is_empty() => {
                let at = below(rng, bytes.len());
                bytes.truncate(at);
            }
            2 => {
                let at = below(rng, bytes.len() + 1);
                bytes.insert(at, rng.next_u32() as u8);
            }
            3 if bytes.len() > 2 => {
                let at = below(rng, bytes.len() - 1);
                bytes.remove(at);
            }
            _ => {
                let copy = bytes.clone();
                bytes.extend(copy);
            }
        }
    }
}

#[test]
fn port_validate_never_panics() {
    // Every unmutated corpus event is accepted and survives a round trip unchanged.
    let corpus = corpus();
    let kinds: Vec<&str> = corpus.iter().map(ProviderEvent::kind).collect();
    assert_eq!(
        kinds, EVENT_KINDS,
        "the corpus covers every inbound kind in order"
    );
    for event in &corpus {
        let bytes = event.to_bytes();
        let decoded = validate(&bytes).unwrap_or_else(|e| panic!("{}: {e}", event.kind()));
        assert_eq!(&decoded, event, "{}", event.kind());
    }

    let mut rng = RandomStream::seeded(0x9e37_79b9);
    let (mut accepted, mut rejected) = (0, 0);
    for case in 0..CASES {
        let bytes: Vec<u8> = match case % 4 {
            // Raw garbage of any length.
            0 => (0..below(&mut rng, 300))
                .map(|_| rng.next_u32() as u8)
                .collect(),
            // A valid event with one hostile value somewhere inside.
            1 | 2 => {
                let event = &corpus[below(&mut rng, corpus.len())];
                let mut message = event.to_value();
                let target = if below(&mut rng, 6) == 0 {
                    &mut message
                } else {
                    message.get_mut("data").unwrap()
                };
                mutate_value(&mut rng, target, 0);
                serde_json::to_vec(&message).unwrap()
            }
            // A valid event with its bytes damaged.
            _ => {
                let mut bytes = corpus[below(&mut rng, corpus.len())].to_bytes();
                mutate_bytes(&mut rng, &mut bytes);
                bytes
            }
        };
        match validate(&bytes) {
            Ok(mut event) => {
                accepted += 1;
                // Whatever is accepted is already bounded: normalizing again changes nothing.
                let again = event.clone();
                event.normalize().expect("an accepted event normalizes");
                assert_eq!(event, again);
            }
            Err(error) => {
                rejected += 1;
                let _ = error.to_string();
            }
        }
    }
    assert!(
        accepted > 100 && rejected > 1000,
        "{accepted} accepted, {rejected} rejected"
    );

    // Duplicate keys, oversize, bad UTF-8, wrong envelopes.
    for bad in [
        &br#"{"port":1,"type":"event","kind":"ads.presented","kind":"ads.clicked","data":{"id":1}}"#[..],
        br#"{"port":1,"type":"event","kind":"ads.presented","data":{"id":1,"id":2}}"#,
        br#"{"port":1,"type":"event","kind":"nope","data":{}}"#,
        br#"{"port":1,"type":"request","kind":"ads.presented","data":{"id":1}}"#,
        br#"{"port":1,"type":"event","kind":"ads.presented","data":{"id":1},"extra":1}"#,
        b"\xff\xfe\xfd",
        b"",
        b"[]",
        b"null",
    ] {
        assert!(validate(bad).is_err(), "{}", String::from_utf8_lossy(bad));
    }
    let huge = format!(
        r#"{{"port":1,"type":"event","kind":"ads.presented","data":{{"id":1,"pad":"{}"}}}}"#,
        "x".repeat(70_000)
    );
    assert_eq!(validate(huge.as_bytes()), Err(port::PortError::TooLarge));
}

#[test]
fn display_strings_truncate_and_identities_reject() {
    // A display price over 32 bytes is cut at a character boundary; an unmapped control
    // character is dropped.
    let price = format!("{}\u{1f600}\u{1f600}", "9".repeat(30));
    let event = ProviderEvent::PurchasesCatalog(port::StoreCatalog {
        products: vec![port::StoreCatalogProduct {
            store_product: "p".into(),
            available: true,
            display_price: format!("{price}\u{7}"),
            currency: "USD".into(),
            price_micros: 1,
            title: Some("t".repeat(200)),
        }],
    });
    let ProviderEvent::PurchasesCatalog(catalog) = validate(&event.to_bytes()).unwrap() else {
        panic!("catalog");
    };
    assert_eq!(catalog.products[0].display_price, "9".repeat(30));
    assert_eq!(catalog.products[0].title.as_ref().unwrap().len(), 96);
    // An identity string over its bound rejects the event.
    for event in [
        ev::purchase(&"x".repeat(4097), "p"),
        ev::purchase("id", &"p".repeat(129)),
        ev::reward(1, &"u".repeat(129)),
        ev::purchase("", "p"),
    ] {
        assert!(validate(&event.to_bytes()).is_err());
    }
}
