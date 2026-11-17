//! Granting-message builders and ledger readers shared by `ledger.rs`, `durable.rs` and
//! `crash_windows.rs`. Include with `#[path = "support/grants.rs"] mod grants;` beside
//! `mod support;` and `mod probe;`.
#![allow(dead_code)]
use super::probe;
use super::support::{self, INSTANCE, SESSION};
use engine_core::progress::ProgressSave;
use engine_core::{Engine, InputMessage};
use engine_platform::api;
use engine_platform::manifest::PlatformManifest;
use engine_platform::state::{Grant, InboxItem};
use engine_platform::wire::*;
use uuid::Uuid;

/// `ads.reward(instance, seq)` for placement `feast` in the current session.
pub fn reward(instance: Uuid, seq: u64) -> InputMessage {
    reward_at(instance, seq, "feast", None)
}
pub fn reward_at(instance: Uuid, seq: u64, placement: &str, request: Option<u64>) -> InputMessage {
    support::message(
        &HostMessage::AdsReward(AdsReward {
            request,
            placement: placement.into(),
        }),
        SESSION,
        Some((instance, seq)),
    )
}

/// A verified, unrevoked purchase of `product` (`None` for a store product the build maps
/// to no key).
pub fn transaction(id: &str, product: Option<&str>) -> Transaction {
    Transaction {
        id: id.into(),
        original_id: id.into(),
        product: product.map(str::to_owned),
        store_product: "store.product".into(),
        quantity: 1,
        purchased_utc_ms: 1_790_000_000_000,
        environment: TxEnvironment::Mock,
        verification: Verification::StoreVerified,
        ownership: Ownership::Purchased,
        revoked_utc_ms: None,
        revocation: None,
        revoked_percent_milli: None,
    }
}
pub fn purchase(instance: Uuid, seq: u64, transaction: Transaction) -> InputMessage {
    purchase_for(instance, seq, transaction, None)
}
pub fn purchase_for(
    instance: Uuid,
    seq: u64,
    transaction: Transaction,
    request: Option<u64>,
) -> InputMessage {
    support::message(
        &HostMessage::PurchasesTransaction(PurchasesTransaction {
            request,
            transaction,
        }),
        SESSION,
        Some((instance, seq)),
    )
}
pub fn floor(instance: Uuid, seq: u64) -> InputMessage {
    support::message(
        &HostMessage::JournalFloor(JournalFloor { instance, seq }),
        SESSION,
        None,
    )
}
pub fn finished(id: &str) -> InputMessage {
    support::message(
        &HostMessage::PurchasesFinished(PurchasesFinished {
            transaction_id: id.into(),
            status: FinishStatus::Ok,
        }),
        SESSION,
        None,
    )
}
pub fn revoked(id: &str, revocation: Option<Revocation>, percent: Option<u32>) -> InputMessage {
    support::message(
        &HostMessage::PurchasesRevoked(PurchasesRevoked {
            transaction_id: id.into(),
            revoked_utc_ms: 1_790_000_100_000,
            revocation,
            revoked_percent_milli: percent,
        }),
        SESSION,
        None,
    )
}
pub fn entitlements(complete: bool, basis_serial: u64, items: &[(&str, EntState)]) -> InputMessage {
    support::message(
        &HostMessage::PurchasesEntitlements(PurchasesEntitlements {
            complete,
            basis_serial,
            as_of_utc_ms: 1_790_000_200_000,
            items: items
                .iter()
                .map(|(product, state)| EntitlementItem {
                    product: (*product).into(),
                    state: *state,
                    original_transaction_id: "tx-store".into(),
                    expires_utc_ms: None,
                    ownership: Ownership::Purchased,
                })
                .collect(),
        }),
        SESSION,
        None,
    )
}

/// Send the messages in one step.
pub fn deliver(engine: &mut Engine, messages: Vec<InputMessage>) {
    support::step(engine, messages, &[]);
}

/// Send the messages in one step and return the receipts it recorded (the ring keeps 32,
/// so a step stays under that).
pub fn deliver_receipts(
    engine: &mut Engine,
    messages: Vec<InputMessage>,
) -> Vec<(String, ReceiptCode)> {
    let before = support::platform(engine).boundary;
    deliver(engine, messages);
    support::platform(engine)
        .receipts
        .ring
        .iter()
        .filter(|receipt| receipt.boundary > before)
        .map(|receipt| (receipt.kind.clone(), receipt.code))
        .collect()
}

pub fn codes(receipts: &[(String, ReceiptCode)]) -> Vec<ReceiptCode> {
    receipts.iter().map(|(_, code)| *code).collect()
}

/// A session of `INSTANCE` is open and the engine has stepped once.
pub fn started(manifest: engine_platform::manifest::PlatformManifest) -> Engine {
    let mut engine = probe::engine(manifest);
    support::open_session(&mut engine);
    engine
}

pub fn mark(engine: &Engine, instance: Uuid) -> Option<u64> {
    support::platform(engine)
        .ledger
        .hwm
        .get(&instance.to_string())
        .map(|mark| mark.seq)
}
pub fn tx_state(engine: &Engine, id: &str) -> Option<TxState> {
    support::platform(engine)
        .ledger
        .transactions
        .get(id)
        .map(|record| record.state)
}
pub fn inbox_len(engine: &Engine) -> usize {
    support::platform(engine).inbox.items.len()
}

/// `api::take_inbox` called from a system of the next step.
pub fn take_inbox(engine: &mut Engine) -> Vec<InboxItem> {
    probe::probe(engine, api::take_inbox)
}

/// Grant `count` ad rewards of `INSTANCE` starting after its current mark, in steps of
/// at most 8 messages (the platform reservation).
pub fn fill_inbox(engine: &mut Engine, count: usize) {
    let mut seq = mark(engine, INSTANCE).unwrap_or(0);
    let mut left = count;
    while left > 0 {
        let batch = left.min(8);
        let messages = (0..batch)
            .map(|n| reward(INSTANCE, seq + 1 + n as u64))
            .collect();
        deliver(engine, messages);
        seq += batch as u64;
        left -= batch;
    }
}

// ------------------------------------------------- the game's side: coins and saves

/// What the fixture game pays for a grant: 10 coins per ad reward, 100 per purchased unit.
/// The coins are the game's own progress, so "exactly once" reads as a total.
pub fn coins(engine: &Engine) -> u32 {
    engine
        .world()
        .resource::<support::lanes::FixtureProgress>()
        .map_or(0, |progress| progress.coins)
}

/// The game takes the inbox and credits its coins; returns the items it took.
pub fn credit(engine: &mut Engine) -> Vec<InboxItem> {
    probe::probe(engine, |world| {
        let items = api::take_inbox(world);
        let gain: u32 = items
            .iter()
            .map(|item| match item {
                InboxItem::Grant(Grant::AdReward { .. }) => 10,
                InboxItem::Grant(Grant::Purchase { quantity, .. }) => 100 * u32::from(*quantity),
                _ => 0,
            })
            .sum();
        world
            .resource_mut::<support::lanes::FixtureProgress>()
            .expect("fixture progress")
            .coins += gain;
        items
    })
}

/// A durable progress save of the engine's world.
pub fn save(engine: &Engine) -> ProgressSave {
    engine
        .capture_progress("test")
        .unwrap_or_else(|error| panic!("capture failed: {} {}", error.code, error.message))
}

/// A fresh runtime built from a progress save, as after a crash or an app update: the
/// game's progress and the platform section are seeded before startup, and the new
/// runtime has no session until the host attaches.
pub fn restored(manifest: PlatformManifest, save: &ProgressSave) -> Engine {
    let builder = probe::builder(manifest);
    let prepared = builder
        .prepare_progress(save)
        .unwrap_or_else(|error| panic!("prepare failed: {} {}", error.code, error.message));
    builder
        .build_with_resources(support::scene(), save.seed.into(), prepared.resource_seeds)
        .expect("a runtime built from the save")
}
