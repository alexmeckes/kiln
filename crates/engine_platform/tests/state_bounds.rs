//! I13: one past each bound of the contract's Bounds table that lives in state fails
//! validation, and the bound itself passes.
mod support;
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
    // Owners (a scene resource): at most 32.
    let owners = |n: u64| PlatformOwners {
        synced: true,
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
    fails(&|s| s.desired.user_properties = BTreeMap::from([("a".into(), "x".repeat(37))]));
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
