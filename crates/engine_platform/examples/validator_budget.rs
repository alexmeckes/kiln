//! I13: the per-tick validators at full capacity everywhere. Fills requests, effects,
//! inbox, ledger, finish queue, entitlements, marks, receipts, both config snapshots and
//! the catalog, uses a maximal manifest and a full notification plan, then times 10,000
//! validations (typed validator plus world validator). Prints JSON; exits 1 when the
//! median is above 25 microseconds.
//!
//! `cargo run -p engine_platform --release --example validator_budget`
#[path = "support/lanes.rs"]
mod lanes;

use engine_core::EngineBuilder;
use engine_platform::manifest::PlatformManifest;
use engine_platform::state::*;
use engine_platform::wire::*;
use lanes::{Shape, shaped_manifest};
use serde_json::json;
use std::collections::BTreeMap;
use std::hint::black_box;
use std::time::Instant;
use uuid::Uuid;

const ITERATIONS: usize = 10_000;
const BUDGET_NS: u128 = 25_000;

/// The largest manifest that still registers: every count at its bound where the
/// contract allows it. The 16 KiB envelopes limit the product count, and the 64 KiB
/// extension descriptor limits how many analytics parameters are declarable at once.
fn maximal_manifest() -> (PlatformManifest, usize) {
    let registers = |manifest: &PlatformManifest| {
        let mut builder = EngineBuilder::new();
        engine_platform::install(&mut builder, manifest.clone()).is_ok()
    };
    let shape = |products, events| Shape {
        products,
        placements: 32,
        config_keys: 128,
        experiments: 16,
        events,
        params: 25,
        properties: 16,
        channels: 8,
        urls: 8,
    };
    let products = (1..=64)
        .rev()
        .find(|products| shaped_manifest(shape(*products, 1)).validate().is_ok())
        .expect("a one-product manifest fits the envelopes");
    for events in (1..=64).rev() {
        let manifest = shaped_manifest(shape(products, events));
        if registers(&manifest) {
            return (manifest, products);
        }
    }
    unreachable!("a one-event manifest registers")
}

fn full_state(manifest: &PlatformManifest) -> PlatformState {
    let session = Uuid::from_u128(1);
    let mut state = PlatformState {
        boundary: 1_000,
        ready: true,
        session: Some(HostSession {
            session,
            info: lanes::session_info(Uuid::from_u128(2), &[]),
        }),
        ..Default::default()
    };
    // Requests: 32 records, a mix of pending and done, with declared keys.
    state.requests.serial = 32;
    for id in 1..=32u64 {
        let request = match id % 4 {
            0 => PlatformRequest::AdsShow {
                format: AdFormat::Rewarded,
                placement: manifest.placements[0].key.clone(),
            },
            1 => PlatformRequest::PurchasesRestore {},
            2 => PlatformRequest::PersistenceFlush {
                reason: "budget".into(),
            },
            _ => PlatformRequest::ShareImage {
                target: ShareTarget::UiRoot,
                width_px: 512,
                height_px: 512,
                text: Some("x".repeat(280)),
                url: Some(manifest.urls[0].0.clone()),
            },
        };
        state.requests.records.insert(
            id,
            RequestRecord {
                id,
                session,
                request,
                owned: false,
                issued_tick: id,
                issued_boundary: id,
                state: if id % 2 == 0 {
                    RequestState::Pending
                } else {
                    RequestState::Done {
                        outcome: Outcome::Abandoned,
                    }
                },
            },
        );
    }
    // Effects: 128 analytics events with 25 parameters each.
    state.effects.serial = 500;
    state.effects.appended = 32;
    for n in 0..128u64 {
        state.effects.entries.push(EffectEntry {
            serial: 373 + n,
            tick: n,
            effect: Effect::AnalyticsEvent {
                name: manifest.analytics[0].name.clone(),
                params: (0..25)
                    .map(|p| (format!("param_{p:02}"), json!(p)))
                    .collect(),
            },
        });
    }
    // Desired: full plan, properties, preload.
    state.desired.revision = 77;
    state.desired.plan = (0..16)
        .map(|n| PlanEntry {
            key: format!("plan_{n:02}"),
            fire: Fire::At {
                utc_ms: 1_790_000_000_000 + n,
            },
            window_min: 240,
            channel: manifest.notification_channels[0].key.clone(),
            title: "t".repeat(128),
            body: "b".repeat(384),
            thread: Some("h".repeat(64)),
        })
        .collect();
    state.desired.user_properties = manifest
        .user_properties
        .iter()
        .map(|p| (p.name.clone(), "paid".repeat(9)))
        .collect();
    state.desired.ad_preload = AdFormat::ALL.to_vec();
    // Facts: availability for every placement and format, catalog, both snapshots.
    state.facts.ads_availability = AdFormat::ALL
        .iter()
        .flat_map(|format| {
            manifest
                .placements
                .iter()
                .map(|placement| AvailabilityEntry {
                    format: *format,
                    placement: placement.key.clone(),
                    ready: true,
                })
        })
        .collect();
    state
        .facts
        .ads_availability
        .sort_by(|a, b| (a.format, a.placement.as_str()).cmp(&(b.format, b.placement.as_str())));
    state.facts.catalog = Some(PurchasesCatalog {
        products: (0..64)
            .map(|n| CatalogProduct {
                product: format!("product_{n:02}"),
                available: true,
                display_price: "p".repeat(32),
                currency: "USD".into(),
                price_micros: 1,
                title: Some("t".repeat(96)),
            })
            .collect(),
    });
    let snapshot = RemoteConfigSnapshot {
        revision: "r".repeat(64),
        fetched_utc_ms: 1,
        source: ConfigSource::Network,
        values: manifest
            .remote_config
            .iter()
            .map(|k| (k.key.clone(), json!(1)))
            .collect(),
        experiments: manifest
            .experiments
            .iter()
            .map(|e| (e.key.clone(), "left".into()))
            .collect(),
    };
    state.facts.remote_config.active = Some(snapshot.clone());
    state.facts.remote_config.staged = Some(snapshot);
    // Entitlements, inbox, ledger, finish queue, marks.
    state.ledger.admission_serial = 5_000;
    state.entitlements.items = (0..64)
        .map(|n| {
            (
                format!("product_{n:02}"),
                Entitlement {
                    state: EntState::Active,
                    provisional_serial: Some(4_000),
                    as_of_utc_ms: 1,
                    original_transaction_id: "o".repeat(128),
                    expires_utc_ms: Some(2),
                    ownership: Ownership::Purchased,
                },
            )
        })
        .collect();
    state.inbox.serial = 64;
    state.inbox.items = (1..=64)
        .map(|serial| InboxEntry {
            serial,
            item: InboxItem::Grant(Grant::AdReward {
                placement: manifest.placements[0].key.clone(),
                request: Some(serial),
            }),
        })
        .collect();
    state.ledger.transactions = (0..256)
        .map(|n| {
            (
                format!("transaction-{n:04}"),
                TransactionRecord {
                    product: Some("product_00".into()),
                    kind: None,
                    quantity: 1,
                    granted_serial: n,
                    state: if n < 64 {
                        TxState::Granted
                    } else {
                        TxState::Finished
                    },
                },
            )
        })
        .collect();
    state.ledger.finish_queue = (0..64).map(|n| format!("transaction-{n:04}")).collect();
    state.ledger.hwm = (0..8u128)
        .map(|n| {
            (
                Uuid::from_u128(n + 100).to_string(),
                Mark {
                    seq: 9,
                    last_serial: 4_000 + n as u64,
                },
            )
        })
        .collect();
    // Receipts.
    state.receipts.ring = (0..32)
        .map(|n| Receipt {
            boundary: 900 + n,
            kind: "k".repeat(48),
            code: ReceiptCode::Duplicate,
            detail: "d".repeat(128),
        })
        .collect();
    state.receipts.emitted = vec![ReceiptCode::Duplicate; 16];
    state
}

fn main() {
    let (manifest, products) = maximal_manifest();
    let state = full_state(&manifest);
    state.validate().expect("the full state is valid");
    let mut builder = EngineBuilder::new();
    // A monetized game registers a progress contract (`platform_progress_contract_required`).
    builder
        .register_resource(
            lanes::PROGRESS_RESOURCE,
            lanes::FixtureProgress::default(),
            |_| Ok(()),
        )
        .expect("progress resource");
    builder
        .register_progress(lanes::progress_contract())
        .expect("progress contract");
    engine_platform::install(&mut builder, manifest.clone()).expect("install");
    let initial = BTreeMap::from([(
        engine_platform::STATE_RESOURCE.to_owned(),
        serde_json::to_value(&state).expect("state"),
    )]);
    let engine = builder
        .build_with_resources(lanes::scene(), 1, initial)
        .expect("a full-capacity state starts a world");
    let world = engine.world();

    let mut samples = Vec::with_capacity(ITERATIONS);
    for _ in 0..ITERATIONS {
        let started = Instant::now();
        black_box(black_box(&state).validate()).expect("typed validator");
        black_box(validate_world(black_box(world))).expect("world validator");
        samples.push(started.elapsed().as_nanos());
    }
    samples.sort_unstable();
    let median = samples[ITERATIONS / 2];
    let report = json!({
        "iterations": ITERATIONS,
        "median_ns": median,
        "p99_ns": samples[ITERATIONS * 99 / 100],
        "max_ns": samples[ITERATIONS - 1],
        "budget_ns": BUDGET_NS,
        "passed": median <= BUDGET_NS,
        "manifest": {
            "products": products,
            "placements": manifest.placements.len(),
            "config_keys": manifest.remote_config.len(),
            "experiments": manifest.experiments.len(),
            "events": manifest.analytics.len(),
            "params_per_event": 25,
            "user_properties": manifest.user_properties.len(),
        },
    });
    println!("{}", serde_json::to_string_pretty(&report).expect("report"));
    if median > BUDGET_NS {
        std::process::exit(1);
    }
}
