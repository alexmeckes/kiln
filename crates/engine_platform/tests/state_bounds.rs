//! I13: one past each bound of the contract's Bounds table that lives in state fails
//! validation, and the bound itself passes.
mod support;
use engine_platform::clock::WallStamp;
use engine_platform::state::*;
use engine_platform::wire::*;
use serde_json::json;
use std::collections::BTreeMap;
use support::lanes::session_info;
use uuid::Uuid;

fn record(id: u64) -> RequestRecord {
    RequestRecord {
        id,
        session: Uuid::nil(),
        request: PlatformRequest::PurchasesRestore {},
        owned: false,
        issued_tick: 0,
        issued_boundary: 0,
        state: RequestState::Pending,
    }
}
fn entry(serial: u64) -> EffectEntry {
    EffectEntry {
        serial,
        tick: 0,
        effect: Effect::HapticsPlay {
            pattern: HapticPattern::Selection,
        },
    }
}
fn plan_entry(n: usize) -> PlanEntry {
    PlanEntry {
        key: format!("p{n}"),
        fire: Fire::At { utc_ms: 1 },
        window_min: 0,
        channel: "reminders".into(),
        title: "t".into(),
        body: "b".into(),
        thread: None,
    }
}
fn receipt(n: u64) -> Receipt {
    Receipt {
        boundary: n,
        kind: "k".into(),
        code: ReceiptCode::Malformed,
        detail: String::new(),
    }
}
fn snapshot(values: usize, experiments: usize) -> RemoteConfigSnapshot {
    RemoteConfigSnapshot {
        revision: "r".into(),
        fetched_utc_ms: 0,
        source: ConfigSource::Cache,
        values: (0..values)
            .map(|n| (format!("k{n:03}"), json!(1)))
            .collect(),
        experiments: (0..experiments)
            .map(|n| (format!("e{n:02}"), "a".to_string()))
            .collect(),
    }
}
fn transaction(state: TxState) -> TransactionRecord {
    TransactionRecord {
        product: None,
        kind: None,
        quantity: 1,
        granted_serial: 0,
        state,
    }
}
fn entitlement() -> Entitlement {
    Entitlement {
        state: EntState::Active,
        provisional_serial: None,
        as_of_utc_ms: 0,
        original_transaction_id: "t".into(),
        expires_utc_ms: None,
        ownership: Ownership::Purchased,
    }
}
fn product(n: usize) -> CatalogProduct {
    CatalogProduct {
        product: format!("p{n}"),
        available: true,
        display_price: "$1".into(),
        currency: "USD".into(),
        price_micros: 1,
        title: None,
    }
}

type TextSetup = fn(&mut PlatformState, String);
struct TextBound {
    name: &'static str,
    max: usize,
    set: TextSetup,
}
fn session_with(state: &mut PlatformState, edit: impl FnOnce(&mut SessionInfo)) {
    let mut info = session_info(Uuid::nil(), &[]);
    edit(&mut info);
    state.session = Some(HostSession {
        session: Uuid::nil(),
        info,
    });
}
fn with_request(state: &mut PlatformState, request: PlatformRequest, outcome: Option<Outcome>) {
    let mut record = record(1);
    record.request = request;
    if let Some(outcome) = outcome {
        record.state = RequestState::Done { outcome };
    }
    state.requests.serial = 1;
    state.requests.records = [(1, record)].into();
}
fn with_effect(state: &mut PlatformState, effect: Effect) {
    state.effects.serial = 1;
    state.effects.entries = vec![EffectEntry {
        serial: 1,
        tick: 0,
        effect,
    }];
}
fn with_inbox(state: &mut PlatformState, item: InboxItem) {
    state.inbox.serial = 1;
    state.inbox.items = vec![InboxEntry { serial: 1, item }];
}
fn with_snapshot(state: &mut PlatformState, edit: impl FnOnce(&mut RemoteConfigSnapshot)) {
    let mut snapshot = snapshot(0, 0);
    edit(&mut snapshot);
    state.facts.remote_config.active = Some(snapshot);
}
fn share(text: Option<String>, url: Option<String>) -> PlatformRequest {
    PlatformRequest::ShareImage {
        target: ShareTarget::Camera,
        width_px: 64,
        height_px: 64,
        text,
        url,
    }
}
fn text_bounds() -> Vec<TextBound> {
    vec![
        TextBound {
            name: "session app_version",
            max: 32,
            set: |s, t| session_with(s, |i| i.app_version = t),
        },
        TextBound {
            name: "session os",
            max: 32,
            set: |s, t| session_with(s, |i| i.os = t),
        },
        TextBound {
            name: "session locale",
            max: 35,
            set: |s, t| session_with(s, |i| i.locale = t),
        },
        TextBound {
            name: "session launch notification key",
            max: 48,
            set: |s, t| session_with(s, |i| i.launch.from_notification = Some(t)),
        },
        TextBound {
            name: "ads.show placement",
            max: 48,
            set: |s, t| {
                with_request(
                    s,
                    PlatformRequest::AdsShow {
                        format: AdFormat::Rewarded,
                        placement: t,
                    },
                    None,
                )
            },
        },
        TextBound {
            name: "purchases.buy product",
            max: 48,
            set: |s, t| {
                with_request(
                    s,
                    PlatformRequest::PurchasesBuy {
                        product: t,
                        quantity: 1,
                    },
                    None,
                )
            },
        },
        TextBound {
            name: "share text",
            max: 280,
            set: |s, t| with_request(s, share(Some(t), None), None),
        },
        TextBound {
            name: "share url key",
            max: 48,
            set: |s, t| with_request(s, share(None, Some(t)), None),
        },
        TextBound {
            name: "persistence.flush reason",
            max: 32,
            set: |s, t| with_request(s, PlatformRequest::PersistenceFlush { reason: t }, None),
        },
        TextBound {
            name: "cloud.upload local revision",
            max: 64,
            set: |s, t| {
                with_request(
                    s,
                    PlatformRequest::CloudUpload {
                        local_slot_revision: t,
                    },
                    None,
                )
            },
        },
        TextBound {
            name: "cloud.download remote revision",
            max: 64,
            set: |s, t| {
                with_request(
                    s,
                    PlatformRequest::CloudDownload {
                        remote_revision: t,
                        local_slot_revision: "l".into(),
                    },
                    None,
                )
            },
        },
        TextBound {
            name: "cloud.download local revision",
            max: 64,
            set: |s, t| {
                with_request(
                    s,
                    PlatformRequest::CloudDownload {
                        remote_revision: "r".into(),
                        local_slot_revision: t,
                    },
                    None,
                )
            },
        },
        TextBound {
            name: "cloud.adopt preparation hash",
            max: 64,
            set: |s, t| {
                with_request(
                    s,
                    PlatformRequest::CloudAdopt {
                        preparation_hash: t,
                    },
                    None,
                )
            },
        },
        TextBound {
            name: "outcome transaction id",
            max: 128,
            set: |s, t| {
                with_request(
                    s,
                    PlatformRequest::PurchasesRestore {},
                    Some(Outcome::Purchased { transaction_id: t }),
                )
            },
        },
        TextBound {
            name: "outcome preparation hash",
            max: 64,
            set: |s, t| {
                let mut outcome = Outcome::completed();
                if let Outcome::Completed {
                    preparation_hash, ..
                } = &mut outcome
                {
                    *preparation_hash = Some(t);
                }
                with_request(
                    s,
                    PlatformRequest::CloudAdopt {
                        preparation_hash: "h".into(),
                    },
                    Some(outcome),
                )
            },
        },
        TextBound {
            name: "outcome remote revision",
            max: 64,
            set: |s, t| {
                with_request(
                    s,
                    PlatformRequest::PurchasesRestore {},
                    Some(Outcome::Committed {
                        tick: None,
                        remote_revision: Some(t),
                    }),
                )
            },
        },
        TextBound {
            name: "opened notification key",
            max: 48,
            set: |s, t| {
                s.facts.notifications.opened = Some(OpenedNotification {
                    key: t,
                    plan_revision: None,
                    serial: 1,
                })
            },
        },
        TextBound {
            name: "ads revenue placement",
            max: 48,
            set: |s, t| s.facts.ads_revenue = Some(revenue(t, "USD".into())),
        },
        TextBound {
            name: "ads revenue currency",
            max: 3,
            set: |s, t| s.facts.ads_revenue = Some(revenue("feast".into(), t)),
        },
        TextBound {
            name: "ads availability placement",
            max: 48,
            set: |s, t| {
                s.facts.ads_availability = vec![AvailabilityEntry {
                    format: AdFormat::Rewarded,
                    placement: t,
                    ready: true,
                }]
            },
        },
        TextBound {
            name: "catalog product key",
            max: 48,
            set: |s, t| {
                s.facts.catalog = Some(PurchasesCatalog {
                    products: vec![CatalogProduct {
                        product: t,
                        ..product(0)
                    }],
                })
            },
        },
        TextBound {
            name: "catalog currency",
            max: 3,
            set: |s, t| {
                s.facts.catalog = Some(PurchasesCatalog {
                    products: vec![CatalogProduct {
                        currency: t,
                        ..product(0)
                    }],
                })
            },
        },
        TextBound {
            // 256 characters of up to four bytes (MAX_CONFIG_TEXT_CHARS).
            name: "config text value",
            max: 1024,
            set: |s, t| with_snapshot(s, |c| drop(c.values.insert("k".into(), json!(t)))),
        },
        TextBound {
            name: "config key",
            max: 48,
            set: |s, t| with_snapshot(s, |c| drop(c.values.insert(t, json!(1)))),
        },
        TextBound {
            name: "experiment variant",
            max: 48,
            set: |s, t| with_snapshot(s, |c| drop(c.experiments.insert("e".into(), t))),
        },
        TextBound {
            name: "experiment key",
            max: 48,
            set: |s, t| with_snapshot(s, |c| drop(c.experiments.insert(t, "a".into()))),
        },
        TextBound {
            name: "cloud remote revision fact",
            max: 64,
            set: |s, t| {
                s.facts.cloud = Some(CloudStatus {
                    available: true,
                    signed_in: true,
                    remote: Some(CloudRemote {
                        revision: t,
                        saved_utc_ms: 0,
                        progress_key: engine_numeric::BigNum::ZERO,
                    }),
                })
            },
        },
        TextBound {
            name: "analytics param name",
            max: 48,
            set: |s, t| {
                with_effect(
                    s,
                    Effect::AnalyticsEvent {
                        name: "e".into(),
                        params: BTreeMap::from([(t, json!(1))]),
                    },
                )
            },
        },
        TextBound {
            name: "analytics param text",
            max: 256,
            set: |s, t| {
                with_effect(
                    s,
                    Effect::AnalyticsEvent {
                        name: "e".into(),
                        params: BTreeMap::from([("p".into(), json!(t))]),
                    },
                )
            },
        },
        TextBound {
            name: "open_url key",
            max: 48,
            set: |s, t| with_effect(s, Effect::SystemOpenUrl { url: t }),
        },
        TextBound {
            name: "receipt effect kind",
            max: 48,
            set: |s, t| {
                with_effect(
                    s,
                    Effect::PlatformReceipt {
                        kind: t,
                        code: ReceiptCode::Malformed,
                    },
                )
            },
        },
        TextBound {
            name: "plan channel",
            max: 48,
            set: |s, t| {
                s.desired.plan = vec![PlanEntry {
                    channel: t,
                    ..plan_entry(0)
                }]
            },
        },
        TextBound {
            name: "user property name",
            max: 24,
            set: |s, t| s.desired.user_properties = BTreeMap::from([(t, "free".into())]),
        },
        TextBound {
            name: "inbox ad reward placement",
            max: 48,
            set: |s, t| {
                with_inbox(
                    s,
                    InboxItem::Grant(Grant::AdReward {
                        placement: t,
                        request: None,
                    }),
                )
            },
        },
        TextBound {
            name: "inbox purchase product",
            max: 48,
            set: |s, t| with_inbox(s, purchase_grant(t, "tx".into())),
        },
        TextBound {
            name: "inbox purchase transaction id",
            max: 128,
            set: |s, t| with_inbox(s, purchase_grant("p".into(), t)),
        },
        TextBound {
            name: "inbox entitlement product",
            max: 48,
            set: |s, t| {
                with_inbox(
                    s,
                    InboxItem::EntitlementChanged {
                        product: t,
                        state: EntState::Active,
                    },
                )
            },
        },
        TextBound {
            name: "inbox revoked transaction id",
            max: 128,
            set: |s, t| {
                with_inbox(
                    s,
                    InboxItem::TransactionRevoked {
                        transaction_id: t,
                        revocation: None,
                        revoked_percent_milli: None,
                    },
                )
            },
        },
        TextBound {
            name: "ledger product",
            max: 48,
            set: |s, t| {
                s.ledger.transactions = BTreeMap::from([(
                    "tx".into(),
                    TransactionRecord {
                        product: Some(t),
                        ..transaction(TxState::Finished)
                    },
                )])
            },
        },
    ]
}
fn revenue(placement: String, currency: String) -> AdsRevenue {
    AdsRevenue {
        format: AdFormat::Rewarded,
        placement,
        value_micros: 1,
        currency,
        precision: Precision::Estimated,
    }
}
fn purchase_grant(product: String, transaction_id: String) -> InboxItem {
    InboxItem::Grant(Grant::Purchase {
        product,
        product_kind: engine_platform::manifest::ProductKind::NonConsumable,
        quantity: 1,
        transaction_id,
        request: None,
    })
}

type IntSetup = fn(&mut PlatformState, i64);
struct IntBound {
    name: &'static str,
    max: i64,
    set: IntSetup,
}
fn int_bounds() -> Vec<IntBound> {
    const SAFE: i64 = MAX_INT as i64;
    fn sample(s: &mut PlatformState, edit: impl FnOnce(&mut ClockSample)) {
        let mut sample = ClockSample {
            utc_ms: 0,
            utc_offset_min: 0,
            monotonic_ms: 0,
            boot: None,
            trust: Trust::Device,
        };
        edit(&mut sample);
        s.facts.clock.sample = Some(sample);
    }
    vec![
        IntBound {
            name: "clock sample utc_ms",
            max: SAFE,
            set: |s, v| sample(s, |c| c.utc_ms = v as u64),
        },
        IntBound {
            name: "clock sample monotonic_ms",
            max: SAFE,
            set: |s, v| sample(s, |c| c.monotonic_ms = v as u64),
        },
        IntBound {
            name: "clock sample utc_offset_min",
            max: 840,
            set: |s, v| sample(s, |c| c.utc_offset_min = v as i32),
        },
        IntBound {
            name: "clock at_tick",
            max: SAFE,
            set: |s, v| s.facts.clock.at_tick = v as u64,
        },
        IntBound {
            name: "clock last_tick",
            max: SAFE,
            set: |s, v| s.facts.clock.last_tick = v as u64,
        },
        IntBound {
            name: "clock baseline",
            max: SAFE,
            set: |s, v| {
                s.facts.clock.baseline = Some(WallStamp {
                    utc_ms: v as u64,
                    monotonic_ms: 0,
                    boot: None,
                    trust: Trust::Device,
                })
            },
        },
        IntBound {
            name: "session build",
            max: SAFE,
            set: |s, v| session_with(s, |i| i.build = v as u64),
        },
        IntBound {
            name: "request issued tick",
            max: SAFE,
            set: |s, v| {
                with_request(s, PlatformRequest::PurchasesRestore {}, None);
                s.requests.records.get_mut(&1).unwrap().issued_tick = v as u64;
            },
        },
        IntBound {
            name: "outcome tick",
            max: SAFE,
            set: |s, v| {
                with_request(
                    s,
                    PlatformRequest::PersistenceFlush { reason: "r".into() },
                    Some(Outcome::Committed {
                        tick: Some(v as u64),
                        remote_revision: None,
                    }),
                )
            },
        },
        IntBound {
            name: "ads revenue value",
            max: SAFE,
            set: |s, v| {
                let mut revenue = revenue("feast".into(), "USD".into());
                revenue.value_micros = v as u64;
                s.facts.ads_revenue = Some(revenue);
            },
        },
        IntBound {
            name: "catalog price",
            max: SAFE,
            set: |s, v| {
                s.facts.catalog = Some(PurchasesCatalog {
                    products: vec![CatalogProduct {
                        price_micros: v as u64,
                        ..product(0)
                    }],
                })
            },
        },
        IntBound {
            name: "config fetched_utc_ms",
            max: SAFE,
            set: |s, v| with_snapshot(s, |c| c.fetched_utc_ms = v as u64),
        },
        IntBound {
            name: "entitlement as_of_utc_ms",
            max: SAFE,
            set: |s, v| {
                s.entitlements.items = BTreeMap::from([(
                    "p".into(),
                    Entitlement {
                        as_of_utc_ms: v as u64,
                        ..entitlement()
                    },
                )])
            },
        },
        IntBound {
            name: "entitlement expiry",
            max: SAFE,
            set: |s, v| {
                s.entitlements.items = BTreeMap::from([(
                    "p".into(),
                    Entitlement {
                        expires_utc_ms: Some(v as u64),
                        ..entitlement()
                    },
                )])
            },
        },
        IntBound {
            name: "plan fire time",
            max: SAFE,
            set: |s, v| {
                s.desired.plan = vec![PlanEntry {
                    fire: Fire::At { utc_ms: v as u64 },
                    ..plan_entry(0)
                }]
            },
        },
        IntBound {
            name: "share width",
            max: 2048,
            set: |s, v| {
                with_request(s, share(None, None), None);
                if let PlatformRequest::ShareImage { width_px, .. } =
                    &mut s.requests.records.get_mut(&1).unwrap().request
                {
                    *width_px = v as u32;
                }
            },
        },
        IntBound {
            name: "text_scale_percent",
            max: 400,
            set: |s, v| {
                s.facts.environment = Some(HostEnvironment {
                    reduce_motion: false,
                    text_scale_percent: v as u16,
                    low_power: false,
                })
            },
        },
        IntBound {
            name: "plan fire hour",
            max: 23,
            set: |s, v| {
                s.desired.plan = vec![PlanEntry {
                    fire: Fire::Local {
                        local_day: 0,
                        hour: v as u8,
                        minute: 0,
                    },
                    ..plan_entry(0)
                }]
            },
        },
        IntBound {
            name: "inbox revoked percent",
            max: 100_000,
            set: |s, v| {
                with_inbox(
                    s,
                    InboxItem::TransactionRevoked {
                        transaction_id: "tx".into(),
                        revocation: None,
                        revoked_percent_milli: Some(v as u32),
                    },
                )
            },
        },
    ]
}

type Setup = fn(&mut PlatformState, usize);
struct Bound {
    name: &'static str,
    max: usize,
    set: Setup,
}

#[test]
fn every_bound_enforced() {
    let bounds: Vec<Bound> = vec![
        Bound {
            name: "requests",
            max: 32,
            set: |s, n| {
                s.requests.serial = n as u64;
                s.requests.records = (1..=n as u64).map(|id| (id, record(id))).collect();
            },
        },
        Bound {
            name: "effects",
            max: 128,
            set: |s, n| {
                s.effects.serial = n as u64;
                s.effects.entries = (1..=n as u64).map(entry).collect();
            },
        },
        Bound {
            name: "effects per boundary",
            max: 32,
            set: |s, n| s.effects.appended = n as u32,
        },
        Bound {
            name: "inbox",
            max: 64,
            set: |s, n| {
                s.inbox.serial = n as u64;
                s.inbox.items = (1..=n as u64)
                    .map(|serial| InboxEntry {
                        serial,
                        item: InboxItem::Grant(Grant::AdReward {
                            placement: "feast".into(),
                            request: None,
                        }),
                    })
                    .collect();
            },
        },
        Bound {
            name: "finish queue",
            max: 64,
            set: |s, n| {
                s.ledger.finish_queue = (0..n).map(|i| format!("tx{i}")).collect();
            },
        },
        Bound {
            name: "ledger",
            max: 256,
            set: |s, n| {
                s.ledger.transactions = (0..n)
                    .map(|i| (format!("tx{i:04}"), transaction(TxState::Finished)))
                    .collect();
            },
        },
        Bound {
            name: "instance marks",
            max: 8,
            set: |s, n| {
                s.ledger.hwm = (0..n)
                    .map(|i| {
                        (
                            Uuid::from_u128(i as u128).to_string(),
                            Mark {
                                seq: 0,
                                last_serial: 0,
                            },
                        )
                    })
                    .collect();
            },
        },
        Bound {
            name: "entitlements",
            max: 64,
            set: |s, n| {
                s.entitlements.items = (0..n)
                    .map(|i| (format!("p{i:02}"), entitlement()))
                    .collect();
            },
        },
        Bound {
            name: "catalog products",
            max: 64,
            set: |s, n| {
                s.facts.catalog = Some(PurchasesCatalog {
                    products: (0..n).map(product).collect(),
                });
            },
        },
        Bound {
            name: "notification plan",
            max: 16,
            set: |s, n| {
                s.desired.plan = (0..n).map(plan_entry).collect();
            },
        },
        Bound {
            name: "user properties",
            max: 16,
            set: |s, n| {
                s.desired.user_properties = (0..n)
                    .map(|i| (format!("p{i:02}"), "free".into()))
                    .collect();
            },
        },
        Bound {
            name: "receipts",
            max: 32,
            set: |s, n| {
                s.boundary = n as u64;
                s.receipts.ring = (1..=n as u64).map(receipt).collect();
            },
        },
        Bound {
            name: "receipt events",
            max: 16,
            set: |s, n| {
                s.receipts.emitted = vec![ReceiptCode::Duplicate; n];
            },
        },
        Bound {
            name: "active config values",
            max: 128,
            set: |s, n| {
                s.facts.remote_config.active = Some(snapshot(n, 0));
            },
        },
        Bound {
            name: "staged config values",
            max: 128,
            set: |s, n| {
                s.facts.remote_config.staged = Some(snapshot(n, 0));
            },
        },
        Bound {
            name: "config experiments",
            max: 16,
            set: |s, n| {
                s.facts.remote_config.active = Some(snapshot(0, n));
            },
        },
        Bound {
            name: "ads availability",
            max: 96,
            set: |s, n| {
                s.facts.ads_availability = (0..n)
                    .map(|i| AvailabilityEntry {
                        format: AdFormat::Rewarded,
                        placement: format!("place_{i:03}"),
                        ready: true,
                    })
                    .collect();
            },
        },
        Bound {
            name: "ad preload",
            max: 3,
            set: |s, n| {
                s.desired.ad_preload = AdFormat::ALL.iter().copied().cycle().take(n).collect();
                s.desired.ad_preload.sort();
                s.desired.ad_preload.dedup_by(|a, b| n <= 3 && a == b);
            },
        },
    ];
    for bound in &bounds {
        let mut state = PlatformState::default();
        (bound.set)(&mut state, bound.max);
        state
            .validate()
            .unwrap_or_else(|e| panic!("{} at its bound failed: {e}", bound.name));
        let mut state = PlatformState::default();
        (bound.set)(&mut state, bound.max + 1);
        assert!(
            state.validate().is_err(),
            "{} one past its bound passed",
            bound.name
        );
    }
    // Strings: the bound itself passes, one byte past it fails.
    for bound in text_bounds() {
        let mut state = PlatformState::default();
        (bound.set)(&mut state, "x".repeat(bound.max));
        state
            .validate()
            .unwrap_or_else(|e| panic!("{} at its bound failed: {e}", bound.name));
        let mut state = PlatformState::default();
        (bound.set)(&mut state, "x".repeat(bound.max + 1));
        assert!(
            state.validate().is_err(),
            "{} one past its bound passed",
            bound.name
        );
    }
    // Integers: the maximum passes, one past it fails (and the lower side of `utc_offset_min`).
    for bound in int_bounds() {
        let mut state = PlatformState::default();
        (bound.set)(&mut state, bound.max);
        state
            .validate()
            .unwrap_or_else(|e| panic!("{} at its bound failed: {e}", bound.name));
        let mut state = PlatformState::default();
        (bound.set)(&mut state, bound.max + 1);
        assert!(
            state.validate().is_err(),
            "{} one past its bound passed",
            bound.name
        );
    }
    let mut state = PlatformState::default();
    let offset = |s: &mut PlatformState, v: i32| {
        s.facts.clock.sample = Some(ClockSample {
            utc_ms: 0,
            utc_offset_min: v,
            monotonic_ms: 0,
            boot: None,
            trust: Trust::Device,
        });
    };
    offset(&mut state, -840);
    assert!(state.validate().is_ok());
    offset(&mut state, -841);
    assert!(state.validate().is_err());
    // Owners (a scene resource): at most 32.
    let owners = |n: u64| PlatformOwners {
        synced_boundary: 0,
        owners: (1..=n)
            .map(|id| {
                (
                    id,
                    engine_core::deferred_commands::EntityLifetime {
                        entity_id: Uuid::nil().to_string(),
                        generation: 0,
                    },
                )
            })
            .collect(),
    };
    assert!(owners(32).validate().is_ok());
    assert!(owners(33).validate().is_err());
}

#[test]
fn string_and_order_bounds_enforced() {
    let fails = |edit: &dyn Fn(&mut PlatformState)| {
        let mut state = PlatformState::default();
        edit(&mut state);
        assert!(state.validate().is_err());
    };
    fails(&|s| {
        s.receipts.ring = vec![Receipt {
            detail: "x".repeat(129),
            ..receipt(0)
        }]
    });
    fails(&|s| {
        s.facts.catalog = Some(PurchasesCatalog {
            products: vec![CatalogProduct {
                display_price: "x".repeat(33),
                ..product(0)
            }],
        })
    });
    fails(&|s| {
        s.facts.catalog = Some(PurchasesCatalog {
            products: vec![CatalogProduct {
                title: Some("x".repeat(97)),
                ..product(0)
            }],
        })
    });
    fails(&|s| {
        s.desired.plan = vec![PlanEntry {
            title: "x".repeat(129),
            ..plan_entry(0)
        }]
    });
    fails(&|s| {
        s.desired.plan = vec![PlanEntry {
            body: "x".repeat(385),
            ..plan_entry(0)
        }]
    });
    fails(&|s| {
        s.desired.plan = vec![PlanEntry {
            thread: Some("x".repeat(65)),
            ..plan_entry(0)
        }]
    });
    // 36 characters of up to four bytes; the character bound is checked at the API.
    fails(&|s| s.desired.user_properties = BTreeMap::from([("a".into(), "x".repeat(145))]));
    let mut state = PlatformState::default();
    state.desired.user_properties = BTreeMap::from([("a".into(), "\u{1f600}".repeat(36))]);
    assert!(state.validate().is_ok());
    fails(&|s| {
        s.entitlements.items = BTreeMap::from([(
            "p".into(),
            Entitlement {
                original_transaction_id: "x".repeat(129),
                ..entitlement()
            },
        )])
    });
    fails(&|s| {
        s.ledger.transactions = BTreeMap::from([("x".repeat(129), transaction(TxState::Granted))])
    });
    fails(&|s| s.ledger.finish_queue = vec!["x".repeat(129)]);
    fails(&|s| {
        s.facts.remote_config.active = Some(RemoteConfigSnapshot {
            revision: "x".repeat(65),
            ..snapshot(0, 0)
        })
    });
    // Serial rules.
    fails(&|s| {
        s.effects.serial = 5;
        s.effects.entries = vec![entry(2), entry(2)];
    });
    fails(&|s| {
        s.effects.serial = 1;
        s.effects.entries = vec![entry(2)];
    });
    fails(&|s| {
        s.requests.serial = 1;
        s.requests.records = [(1, record(2))].into();
    });
    fails(&|s| {
        s.requests.serial = 1;
        s.requests.records = [(2, record(2))].into();
    });
    fails(&|s| {
        s.ledger.hwm = [(
            Uuid::nil().to_string(),
            Mark {
                seq: 0,
                last_serial: 5,
            },
        )]
        .into()
    });
    fails(&|s| {
        s.boundary = 1;
        s.receipts.ring = vec![receipt(2)];
    });
    fails(&|s| s.requests.serial = MAX_INT + 1);
    fails(&|s| s.desired.ad_preload = vec![AdFormat::Interstitial, AdFormat::Rewarded]);
    // A valid session state passes.
    let state = PlatformState {
        session: Some(HostSession {
            session: Uuid::nil(),
            info: session_info(Uuid::nil(), &[]),
        }),
        ..Default::default()
    };
    assert!(state.validate().is_ok());
}
