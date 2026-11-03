//! The grant ledger: both granting kinds step by step, the idempotent kinds, entitlements,
//! the inbox and instance marks (contract: "Exactly-once grants").
#[path = "support/grants.rs"]
mod grants;
#[path = "support/probe.rs"]
mod probe;
mod support;

use engine_platform::api;
use engine_platform::manifest::ProductKind;
use engine_platform::monetization;
use engine_platform::state::{Grant, InboxItem, PlatformError, RequestId};
use engine_platform::wire::*;
use grants::*;
use support::*;
use uuid::Uuid;

const OTHER: Uuid = Uuid::from_u128(0xa000_0000_0001);

fn ad_grant(request: Option<u64>) -> InboxItem {
    InboxItem::Grant(Grant::AdReward {
        placement: "feast".into(),
        request,
    })
}
fn purchase_grant(
    product: &str,
    kind: ProductKind,
    quantity: u8,
    id: &str,
    request: Option<u64>,
) -> InboxItem {
    InboxItem::Grant(Grant::Purchase {
        product: product.into(),
        product_kind: kind,
        quantity,
        transaction_id: id.into(),
        request,
    })
}
fn entitlement_changed(product: &str, state: EntState) -> InboxItem {
    InboxItem::EntitlementChanged {
        product: product.into(),
        state,
    }
}
fn request_show(engine: &mut engine_core::Engine) -> Result<RequestId, PlatformError> {
    probe::probe(engine, |world| {
        api::request(
            world,
            PlatformRequest::AdsShow {
                format: AdFormat::Rewarded,
                placement: "feast".into(),
            },
            None,
        )
    })
}
fn entitled(engine: &Engine, product: &str) -> bool {
    monetization::entitled(state(engine), product)
}
use engine_core::Engine;

#[test]
fn ad_reward_paths() {
    let mut engine = started(fixture_manifest());
    let serial = |engine: &Engine| state(engine).ledger.admission_serial;

    // Step 5: grant, advance the mark, count the admission.
    assert!(deliver_receipts(&mut engine, vec![reward(INSTANCE, 1)]).is_empty());
    assert_eq!(mark(&engine, INSTANCE), Some(1));
    assert_eq!(serial(&engine), 1);
    assert_eq!(
        state(&engine).ledger.hwm[&INSTANCE.to_string()].last_serial,
        1
    );

    // Step 1: `s <= hwm` is a duplicate and changes nothing.
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(codes(&receipts), [ReceiptCode::Duplicate]);
    assert_eq!((inbox_len(&engine), serial(&engine)), (1, 1));

    // Step 2: a gap defers; `hwm` stays.
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 3)]);
    assert_eq!(codes(&receipts), [ReceiptCode::DeferredOrder]);
    assert_eq!((mark(&engine, INSTANCE), inbox_len(&engine)), (Some(1), 1));

    // Step 4: an undeclared placement consumes the seq and grants nothing.
    let receipts = deliver_receipts(&mut engine, vec![reward_at(INSTANCE, 2, "nope", None)]);
    assert_eq!(codes(&receipts), [ReceiptCode::UnknownPlacement]);
    assert_eq!((mark(&engine, INSTANCE), inbox_len(&engine)), (Some(2), 1));
    assert_eq!(serial(&engine), 2);

    // Step 3: a full inbox defers and keeps `hwm`, so the re-injection grants later.
    fill_inbox(&mut engine, 63);
    assert_eq!(
        (inbox_len(&engine), mark(&engine, INSTANCE)),
        (64, Some(65))
    );
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 66)]);
    assert_eq!(codes(&receipts), [ReceiptCode::DeferredCapacity]);
    assert_eq!(
        (inbox_len(&engine), mark(&engine, INSTANCE)),
        (64, Some(65))
    );
    let drained = take_inbox(&mut engine);
    assert_eq!(drained.len(), 64);
    assert!(drained.iter().all(|item| *item == ad_grant(None)));
    assert!(deliver_receipts(&mut engine, vec![reward(INSTANCE, 66)]).is_empty());
    assert_eq!(take_inbox(&mut engine), [ad_grant(None)]);

    // The reference to a request of this session is kept; a reward after the terminal
    // result is still granted (`late_reward`); a reference to no record is dropped.
    let id = request_show(&mut engine).expect("request").0;
    deliver(
        &mut engine,
        vec![reward_at(INSTANCE, 67, "feast", Some(id))],
    );
    send(
        &mut engine,
        SESSION,
        &HostMessage::RequestResult {
            request: id,
            outcome: Outcome::Closed { rewarded: true },
        },
    );
    let receipts = deliver_receipts(
        &mut engine,
        vec![reward_at(INSTANCE, 68, "feast", Some(id))],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::LateReward]);
    let receipts = deliver_receipts(
        &mut engine,
        vec![reward_at(INSTANCE, 69, "feast", Some(999))],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::RequestReferenceDropped]);
    assert_eq!(
        take_inbox(&mut engine),
        [ad_grant(Some(id)), ad_grant(Some(id)), ad_grant(None)]
    );
}

#[test]
fn transaction_paths() {
    let mut strict = fixture_manifest();
    strict.purchases_require_verification = true;
    let mut engine = started(strict);

    // Step 8: a consumable grants, queues its finish and has no entitlement.
    let mut coins = transaction("t1", Some("coin_pack"));
    coins.quantity = 3;
    assert!(deliver_receipts(&mut engine, vec![purchase(INSTANCE, 1, coins)]).is_empty());
    assert_eq!(tx_state(&engine, "t1"), Some(TxState::Granted));
    assert_eq!(state(&engine).ledger.finish_queue, ["t1"]);
    assert_eq!(
        take_inbox(&mut engine),
        [purchase_grant(
            "coin_pack",
            ProductKind::Consumable,
            3,
            "t1",
            None
        )]
    );
    assert!(state(&engine).entitlements.items.is_empty());

    // Step 8: a non-consumable grants, writes a provisional entitlement and says so.
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(
            INSTANCE,
            2,
            transaction("t2", Some("remove_wait")),
        )],
    );
    assert!(receipts.is_empty());
    let granted_at = state(&engine).ledger.admission_serial;
    assert_eq!(
        state(&engine).entitlements.items["remove_wait"].provisional_serial,
        Some(granted_at)
    );
    assert!(entitled(&engine, "remove_wait"));
    assert_eq!(state(&engine).ledger.finish_queue, ["t1", "t2"]);
    assert_eq!(
        take_inbox(&mut engine),
        [
            purchase_grant("remove_wait", ProductKind::NonConsumable, 1, "t2", None),
            entitlement_changed("remove_wait", EntState::Active),
        ]
    );

    // Steps 1 and 2.
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(
            INSTANCE,
            2,
            transaction("t2", Some("remove_wait")),
        )],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::Duplicate]);
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(INSTANCE, 4, transaction("t9", Some("coin_pack")))],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::DeferredOrder]);
    assert_eq!(tx_state(&engine, "t9"), None);

    // Step 4: the same id under a new seq is `already_granted`; the mark advances, the
    // finish stays queued once, and nothing is granted again.
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(INSTANCE, 3, transaction("t1", Some("coin_pack")))],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::AlreadyGranted]);
    assert_eq!(mark(&engine, INSTANCE), Some(3));
    assert_eq!(
        (inbox_len(&engine), state(&engine).ledger.finish_queue.len()),
        (0, 2)
    );
    // A `Granted` entry that lost its place in the finish queue gets it back.
    probe::probe(&mut engine, |world| {
        let state = world
            .resource_mut::<engine_platform::state::PlatformState>()
            .unwrap();
        state.ledger.finish_queue.retain(|id| id != "t2");
    });
    deliver(
        &mut engine,
        vec![purchase(
            INSTANCE,
            4,
            transaction("t2", Some("remove_wait")),
        )],
    );
    assert_eq!(state(&engine).ledger.finish_queue, ["t1", "t2"]);
    // Finishing marks `Finished`, pops the queue, and is idempotent.
    deliver(
        &mut engine,
        vec![finished("t1"), finished("t1"), finished("unknown_id")],
    );
    assert_eq!(tx_state(&engine, "t1"), Some(TxState::Finished));
    assert_eq!(state(&engine).ledger.finish_queue, ["t2"]);
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(INSTANCE, 5, transaction("t1", Some("coin_pack")))],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::AlreadyGranted]);
    assert_eq!(state(&engine).ledger.finish_queue, ["t2"]);

    // Step 5: a null or undeclared product is recorded `Unknown` and never finished.
    let receipts = deliver_receipts(
        &mut engine,
        vec![
            purchase(INSTANCE, 6, transaction("t5", None)),
            purchase(INSTANCE, 7, transaction("t6", Some("not_declared"))),
        ],
    );
    assert_eq!(
        codes(&receipts),
        [ReceiptCode::UnknownProduct, ReceiptCode::UnknownProduct]
    );
    assert_eq!(tx_state(&engine, "t5"), Some(TxState::Unknown));
    assert_eq!(tx_state(&engine, "t6"), Some(TxState::Unknown));
    assert_eq!(state(&engine).ledger.finish_queue, ["t2"]);
    assert_eq!(mark(&engine, INSTANCE), Some(7));

    // Step 6: first seen already revoked: recorded `Revoked`, finish queued, no grant.
    let mut refunded = transaction("t7", Some("remove_wait"));
    refunded.revoked_utc_ms = Some(1_790_000_050_000);
    assert!(deliver_receipts(&mut engine, vec![purchase(INSTANCE, 8, refunded)]).is_empty());
    assert_eq!(tx_state(&engine, "t7"), Some(TxState::Revoked));
    assert_eq!(state(&engine).ledger.finish_queue, ["t2", "t7"]);
    assert_eq!(inbox_len(&engine), 0);

    // Step 7: unverified while verification is required: withheld, never finished.
    let mut unverified = transaction("t8", Some("coin_pack"));
    unverified.verification = Verification::Unverified;
    let receipts = deliver_receipts(&mut engine, vec![purchase(INSTANCE, 9, unverified)]);
    assert_eq!(codes(&receipts), [ReceiptCode::Unverified]);
    assert_eq!(tx_state(&engine, "t8"), Some(TxState::Withheld));
    assert_eq!(state(&engine).ledger.finish_queue, ["t2", "t7"]);
    // A server-verified purchase is fine.
    let mut server = transaction("t10", Some("coin_pack"));
    server.verification = Verification::ServerVerified;
    assert!(deliver_receipts(&mut engine, vec![purchase(INSTANCE, 10, server)]).is_empty());
    assert_eq!(tx_state(&engine, "t10"), Some(TxState::Granted));

    // The request reference of a buy of this session is kept.
    take_inbox(&mut engine);
    let id = probe::probe(&mut engine, |world| {
        api::request(
            world,
            PlatformRequest::PurchasesBuy {
                product: "coin_pack".into(),
                quantity: 2,
            },
            None,
        )
        .expect("request")
    })
    .0;
    deliver(
        &mut engine,
        vec![purchase_for(
            INSTANCE,
            11,
            transaction("t11", Some("coin_pack")),
            Some(id),
        )],
    );
    assert_eq!(
        take_inbox(&mut engine),
        [purchase_grant(
            "coin_pack",
            ProductKind::Consumable,
            1,
            "t11",
            Some(id)
        )]
    );
}

/// Step 3 of `purchases.transaction`: the worst case of every outcome must fit before any
/// outcome advances the mark.
#[test]
fn transaction_capacity_defers_until_room() {
    // Finish queue: 64 granted and unfinished.
    let mut engine = started(fixture_manifest());
    for batch in 0..8u64 {
        let messages = (0..8u64)
            .map(|n| {
                let at = batch * 8 + n;
                purchase(
                    INSTANCE,
                    at + 1,
                    transaction(&format!("c{at}"), Some("coin_pack")),
                )
            })
            .collect();
        deliver(&mut engine, messages);
        take_inbox(&mut engine);
    }
    assert_eq!(state(&engine).ledger.finish_queue.len(), 64);
    let late = purchase(INSTANCE, 65, transaction("c64", Some("coin_pack")));
    let receipts = deliver_receipts(&mut engine, vec![late]);
    assert_eq!(codes(&receipts), [ReceiptCode::DeferredCapacity]);
    assert_eq!(mark(&engine, INSTANCE), Some(64));
    deliver(&mut engine, vec![finished("c0")]);
    deliver(
        &mut engine,
        vec![purchase(
            INSTANCE,
            65,
            transaction("c64", Some("coin_pack")),
        )],
    );
    assert_eq!(tx_state(&engine, "c64"), Some(TxState::Granted));
    assert_eq!(mark(&engine, INSTANCE), Some(65));

    // Ledger: a full ledger evicts its oldest `Finished` entry, otherwise it defers.
    let mut engine = started(fixture_manifest());
    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 1, transaction("old", Some("coin_pack")))],
    );
    deliver(&mut engine, vec![finished("old")]);
    unknowns(&mut engine, 2, 255);
    assert_eq!(state(&engine).ledger.transactions.len(), 256);
    deliver(
        &mut engine,
        vec![purchase(
            INSTANCE,
            257,
            transaction("fresh", Some("coin_pack")),
        )],
    );
    assert_eq!(tx_state(&engine, "fresh"), Some(TxState::Granted));
    assert_eq!(tx_state(&engine, "old"), None);
    assert_eq!(state(&engine).ledger.transactions.len(), 256);
    let next = purchase(INSTANCE, 258, transaction("next", Some("coin_pack")));
    let receipts = deliver_receipts(&mut engine, vec![next]);
    assert_eq!(codes(&receipts), [ReceiptCode::DeferredCapacity]);
    assert_eq!(mark(&engine, INSTANCE), Some(257));
    deliver(&mut engine, vec![finished("fresh")]);
    deliver(
        &mut engine,
        vec![purchase(
            INSTANCE,
            258,
            transaction("next", Some("coin_pack")),
        )],
    );
    assert_eq!(tx_state(&engine, "next"), Some(TxState::Granted));
    assert_eq!(tx_state(&engine, "fresh"), None);

    // Inbox: a non-consumable needs two free slots (grant and entitlement change).
    let mut engine = started(fixture_manifest());
    fill_inbox(&mut engine, 63);
    let next = purchase(INSTANCE, 64, transaction("nc", Some("remove_wait")));
    let receipts = deliver_receipts(&mut engine, vec![next]);
    assert_eq!(codes(&receipts), [ReceiptCode::DeferredCapacity]);
    assert_eq!((inbox_len(&engine), tx_state(&engine, "nc")), (63, None));
}

/// `count` transactions of a product the build does not declare, from `first_seq`.
fn unknowns(engine: &mut Engine, first_seq: u64, count: u64) {
    let mut done = 0;
    while done < count {
        let batch = (count - done).min(8);
        let messages = (0..batch)
            .map(|n| {
                let at = done + n;
                purchase(
                    INSTANCE,
                    first_seq + at,
                    transaction(&format!("u{at}"), None),
                )
            })
            .collect();
        deliver(engine, messages);
        done += batch;
    }
}

#[test]
fn withheld_and_unknown_reevaluated() {
    let mut strict = fixture_manifest();
    strict.purchases_require_verification = true;
    let mut engine = started(strict);

    // Withheld until the same id arrives verified: updated in place, then granted.
    let mut unverified = transaction("w1", Some("coin_pack"));
    unverified.verification = Verification::Unverified;
    deliver(&mut engine, vec![purchase(INSTANCE, 1, unverified)]);
    assert_eq!(tx_state(&engine, "w1"), Some(TxState::Withheld));
    assert!(state(&engine).ledger.finish_queue.is_empty());
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(INSTANCE, 2, transaction("w1", Some("coin_pack")))],
    );
    assert!(receipts.is_empty());
    assert_eq!(tx_state(&engine, "w1"), Some(TxState::Granted));
    assert_eq!(state(&engine).ledger.transactions.len(), 1);
    assert_eq!(state(&engine).ledger.finish_queue, ["w1"]);

    // Unknown until the same id arrives for a declared product.
    deliver(
        &mut engine,
        vec![purchase(
            INSTANCE,
            3,
            transaction("k1", Some("future_item")),
        )],
    );
    assert_eq!(tx_state(&engine, "k1"), Some(TxState::Unknown));
    deliver(
        &mut engine,
        vec![purchase(
            INSTANCE,
            4,
            transaction("k1", Some("remove_wait")),
        )],
    );
    assert_eq!(tx_state(&engine, "k1"), Some(TxState::Granted));
    assert_eq!(state(&engine).ledger.transactions.len(), 2);
    assert!(entitled(&engine, "remove_wait"));
    assert_eq!(state(&engine).ledger.finish_queue, ["w1", "k1"]);
    // Still unknown, re-evaluated again, stays unknown and never finishes.
    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 5, transaction("k2", None))],
    );
    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 6, transaction("k2", None))],
    );
    assert_eq!(tx_state(&engine, "k2"), Some(TxState::Unknown));
    assert_eq!(state(&engine).ledger.finish_queue, ["w1", "k1"]);
}

#[test]
fn complete_snapshot_keeps_newer_provisional() {
    let mut engine = started(fixture_manifest());
    deliver(
        &mut engine,
        vec![purchase(
            INSTANCE,
            1,
            transaction("t1", Some("remove_wait")),
        )],
    );
    let granted_at = state(&engine).ledger.admission_serial;
    take_inbox(&mut engine);
    let provisional = |engine: &Engine| state(engine).entitlements.items["remove_wait"].clone();

    // Queries issued before the grant (basis below its serial) cannot erase or change it.
    let before = granted_at - 1;
    for snapshot in [
        entitlements(true, before, &[]),
        entitlements(true, before, &[("remove_wait", EntState::Expired)]),
        entitlements(false, before, &[("remove_wait", EntState::Grace)]),
    ] {
        deliver(&mut engine, vec![snapshot]);
        assert_eq!(provisional(&engine).state, EntState::Active);
        assert_eq!(provisional(&engine).provisional_serial, Some(granted_at));
        assert!(entitled(&engine, "remove_wait"));
        assert!(take_inbox(&mut engine).is_empty());
    }

    // A query issued after the grant is authoritative and clears the provisional mark;
    // `grace` still counts as entitled, and the change is reported.
    deliver(
        &mut engine,
        vec![entitlements(
            true,
            granted_at,
            &[("remove_wait", EntState::Grace)],
        )],
    );
    assert_eq!(provisional(&engine).state, EntState::Grace);
    assert_eq!(provisional(&engine).provisional_serial, None);
    assert!(entitled(&engine, "remove_wait"));
    assert_eq!(
        take_inbox(&mut engine),
        [entitlement_changed("remove_wait", EntState::Grace)]
    );

    // Absent from a complete snapshot is gone; a partial snapshot upserts.
    deliver(&mut engine, vec![entitlements(true, granted_at, &[])]);
    assert!(!entitled(&engine, "remove_wait"));
    assert!(state(&engine).entitlements.items.is_empty());
    assert_eq!(
        take_inbox(&mut engine),
        [entitlement_changed("remove_wait", EntState::Expired)]
    );
    deliver(
        &mut engine,
        vec![entitlements(
            false,
            granted_at,
            &[("remove_wait", EntState::Active)],
        )],
    );
    assert!(entitled(&engine, "remove_wait"));
    assert_eq!(
        take_inbox(&mut engine),
        [entitlement_changed("remove_wait", EntState::Active)]
    );
    // Non-entitled moves are not effective changes; undeclared products are dropped.
    let receipts = deliver_receipts(
        &mut engine,
        vec![entitlements(
            false,
            granted_at,
            &[
                ("remove_wait", EntState::BillingRetry),
                ("mystery", EntState::Active),
            ],
        )],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::UnknownProduct]);
    assert!(!entitled(&engine, "remove_wait"));
    assert!(!state(&engine).entitlements.items.contains_key("mystery"));
    assert_eq!(
        take_inbox(&mut engine),
        [entitlement_changed("remove_wait", EntState::BillingRetry)]
    );
    deliver(
        &mut engine,
        vec![entitlements(
            false,
            granted_at,
            &[("remove_wait", EntState::Expired)],
        )],
    );
    assert!(take_inbox(&mut engine).is_empty());
}

#[test]
fn instance_lru_never_evicts_current() {
    let mut engine = started(fixture_manifest());
    // The session instance sorts before every other key and holds the oldest serial: only
    // an explicit exclusion keeps it, because a floor does not advance the serial.
    let other = |n: u128| Uuid::from_u128(0xa000_0000_0000 + n);
    for n in 0..7 {
        deliver(&mut engine, vec![floor(other(n), 5)]);
    }
    assert_eq!(state(&engine).ledger.hwm.len(), 8);
    let receipts = deliver_receipts(&mut engine, vec![floor(other(7), 5)]);
    assert_eq!(receipts.len(), 2);
    assert_eq!(
        codes(&receipts),
        [ReceiptCode::InstanceEvicted, ReceiptCode::FloorRaised]
    );
    assert_eq!(state(&engine).ledger.hwm.len(), 8);
    assert!(
        mark(&engine, INSTANCE).is_some(),
        "the current instance stays"
    );
    assert_eq!(
        mark(&engine, other(0)),
        None,
        "the least recent other instance went"
    );
    assert_eq!(mark(&engine, other(7)), Some(5));

    // Granting touches the mark with the new serial: the touched instance outlives older ones.
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(
        state(&engine).ledger.hwm[&INSTANCE.to_string()].last_serial,
        1
    );
    deliver(&mut engine, vec![floor(other(8), 5)]);
    assert!(mark(&engine, INSTANCE).is_some());
    assert_eq!(mark(&engine, other(1)), None);
}

#[test]
fn revocation_share_reaches_inbox() {
    let mut engine = started(fixture_manifest());
    let mut coins = transaction("t1", Some("coin_pack"));
    coins.quantity = 3;
    deliver(&mut engine, vec![purchase(INSTANCE, 1, coins)]);
    take_inbox(&mut engine);

    // 1 of 3 consumables refunded: the type and the share travel to the game.
    deliver(
        &mut engine,
        vec![revoked("t1", Some(Revocation::Prorated), Some(33_333))],
    );
    assert_eq!(tx_state(&engine, "t1"), Some(TxState::Revoked));
    assert_eq!(
        take_inbox(&mut engine),
        [InboxItem::TransactionRevoked {
            transaction_id: "t1".into(),
            revocation: Some(Revocation::Prorated),
            revoked_percent_milli: Some(33_333),
        }]
    );
    // Idempotent; an absent type and share mean a full revocation.
    deliver(
        &mut engine,
        vec![revoked("t1", Some(Revocation::Refund), Some(100_000))],
    );
    assert!(take_inbox(&mut engine).is_empty());
    // A finished entry can be revoked too, and an unknown id is a no-op.
    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 2, transaction("t2", Some("coin_pack")))],
    );
    deliver(&mut engine, vec![finished("t2")]);
    take_inbox(&mut engine);
    deliver(
        &mut engine,
        vec![revoked("t2", None, None), revoked("nobody", None, None)],
    );
    assert_eq!(tx_state(&engine, "t2"), Some(TxState::Revoked));
    assert_eq!(
        take_inbox(&mut engine),
        [InboxItem::TransactionRevoked {
            transaction_id: "t2".into(),
            revocation: None,
            revoked_percent_milli: None,
        }]
    );
    // Revoked after the first-seen revoked entry was finished never claws back a grant
    // that did not happen.
    let mut refunded = transaction("t3", Some("coin_pack"));
    refunded.revoked_utc_ms = Some(1_790_000_050_000);
    deliver(&mut engine, vec![purchase(INSTANCE, 3, refunded)]);
    deliver(&mut engine, vec![finished("t3"), revoked("t3", None, None)]);
    assert_eq!(tx_state(&engine, "t3"), Some(TxState::Revoked));
    assert!(take_inbox(&mut engine).is_empty());
    assert!(
        !state(&engine)
            .ledger
            .finish_queue
            .contains(&"t3".to_string())
    );

    // With a full inbox the revocation waits for a redelivery instead of being lost.
    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 4, transaction("t4", Some("coin_pack")))],
    );
    take_inbox(&mut engine);
    fill_inbox(&mut engine, 64);
    let receipts = deliver_receipts(&mut engine, vec![revoked("t4", None, None)]);
    assert_eq!(codes(&receipts), [ReceiptCode::DeferredCapacity]);
    assert_eq!(tx_state(&engine, "t4"), Some(TxState::Granted));
    take_inbox(&mut engine);
    deliver(&mut engine, vec![revoked("t4", None, None)]);
    assert_eq!(tx_state(&engine, "t4"), Some(TxState::Revoked));
    assert_eq!(inbox_len(&engine), 1);
}

#[test]
fn inbox_full_refuses_show_and_buy() {
    let mut engine = started(fixture_manifest());
    let ask = |engine: &mut Engine, request: PlatformRequest| {
        probe::probe(engine, move |world| api::request(world, request, None))
    };
    let show = || PlatformRequest::AdsShow {
        format: AdFormat::Rewarded,
        placement: "feast".into(),
    };
    let buy = |quantity| PlatformRequest::PurchasesBuy {
        product: "coin_pack".into(),
        quantity,
    };

    // Two free slots: allowed.
    fill_inbox(&mut engine, 62);
    assert_eq!(support::platform(&engine).inbox.items.len(), 62);
    let id = ask(&mut engine, show()).expect("two free slots");
    assert!(probe::probe(&mut engine, move |world| api::abandon(
        world, id
    )));
    ask(&mut engine, buy(1)).expect("two free slots");

    // One free slot: `ads.show` and `purchases.buy` are refused, the rest are not.
    fill_inbox(&mut engine, 1);
    assert_eq!(ask(&mut engine, show()), Err(PlatformError::InboxFull));
    assert_eq!(ask(&mut engine, buy(1)), Err(PlatformError::InboxFull));
    ask(&mut engine, PlatformRequest::PurchasesRefreshCatalog {}).expect("not refused");
    // The pending buy holds the buy/restore concurrency group; abandon it first.
    let pending: Vec<u64> = state(&engine)
        .requests
        .records
        .values()
        .filter(|record| record.pending() && record.kind() == RequestKind::PurchasesBuy)
        .map(|record| record.id)
        .collect();
    for id in pending {
        probe::probe(&mut engine, move |world| api::abandon(world, RequestId(id)));
    }
    ask(&mut engine, PlatformRequest::PurchasesRestore {}).expect("not refused");

    // Draining the inbox lifts the refusal; parameter errors keep their own errors.
    take_inbox(&mut engine);
    let id = ask(&mut engine, show()).expect("room again");
    probe::probe(&mut engine, move |world| api::abandon(world, id));
    assert_eq!(
        ask(
            &mut engine,
            PlatformRequest::AdsShow {
                format: AdFormat::Interstitial,
                placement: "feast".into()
            }
        ),
        Err(PlatformError::InvalidParameters)
    );
    assert_eq!(
        ask(
            &mut engine,
            PlatformRequest::PurchasesBuy {
                product: "remove_wait".into(),
                quantity: 2
            }
        ),
        Err(PlatformError::InvalidParameters)
    );
    assert_eq!(
        ask(&mut engine, buy(11)),
        Err(PlatformError::InvalidParameters)
    );
}

#[test]
fn mixed_kind_full_inbox_defers_in_order() {
    let mut engine = started(fixture_manifest());
    fill_inbox(&mut engine, 63);
    let at = mark(&engine, INSTANCE).unwrap();
    // One free slot: the ad reward alone would fit, but the non-consumable before it
    // needs two, and a deferred grant is never overtaken by a later seq of its instance.
    let receipts = deliver_receipts(
        &mut engine,
        vec![
            purchase(INSTANCE, at + 1, transaction("m1", Some("remove_wait"))),
            // Would fit one free slot, and is the very next seq: only the deferral of the
            // transaction before it keeps it out.
            reward(INSTANCE, at + 1),
            reward(INSTANCE, at + 2),
            reward(OTHER, 1),
        ],
    );
    assert_eq!(
        codes(&receipts),
        [
            ReceiptCode::DeferredCapacity,
            ReceiptCode::DeferredOrder,
            ReceiptCode::DeferredOrder
        ]
    );
    assert_eq!(mark(&engine, INSTANCE), Some(at));
    // Another instance is not held back by it.
    assert_eq!(mark(&engine, OTHER), Some(1));
    assert_eq!(inbox_len(&engine), 64);
    // Once the game drains the inbox the re-injection admits them in order.
    take_inbox(&mut engine);
    deliver(
        &mut engine,
        vec![
            purchase(INSTANCE, at + 1, transaction("m1", Some("remove_wait"))),
            reward(INSTANCE, at + 2),
        ],
    );
    assert_eq!(mark(&engine, INSTANCE), Some(at + 2));
    assert_eq!(
        take_inbox(&mut engine),
        [
            purchase_grant("remove_wait", ProductKind::NonConsumable, 1, "m1", None),
            entitlement_changed("remove_wait", EntState::Active),
            ad_grant(None),
        ]
    );
}

#[test]
fn grants_cross_sessions_results_do_not() {
    let mut engine = started(fixture_manifest());
    let first = request_show(&mut engine).expect("request").0;
    // A new session: the request is interrupted, and the old session's result is stale.
    let second = Uuid::from_u128(0x5e55_1012);
    send(
        &mut engine,
        second,
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
    assert_eq!(outcome(&engine, first), Some(&Outcome::Interrupted));
    let stale = message(
        &HostMessage::RequestResult {
            request: first,
            outcome: Outcome::Closed { rewarded: true },
        },
        SESSION,
        None,
    );
    let receipts = deliver_receipts(&mut engine, vec![stale]);
    assert_eq!(codes(&receipts), [ReceiptCode::StaleSession]);

    // Grants stamped with the old session (journaled before the process died) still land,
    // once, with no request reference: they dedupe only by (instance, seq) and id.
    let receipts = deliver_receipts(
        &mut engine,
        vec![
            reward_at(INSTANCE, 1, "feast", Some(first)),
            purchase(INSTANCE, 2, transaction("t1", Some("coin_pack"))),
        ],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::RequestReferenceDropped]);
    assert_eq!(
        take_inbox(&mut engine),
        [
            ad_grant(None),
            purchase_grant("coin_pack", ProductKind::Consumable, 1, "t1", None),
        ]
    );
    // The same events again under the same seqs (any session) are duplicates.
    let again = deliver_receipts(
        &mut engine,
        vec![
            reward(INSTANCE, 1),
            purchase(INSTANCE, 2, transaction("t1", Some("coin_pack"))),
        ],
    );
    assert_eq!(
        codes(&again),
        [ReceiptCode::Duplicate, ReceiptCode::Duplicate]
    );
}

#[test]
fn contiguous_prefix_never_overtaken() {
    let mut engine = started(fixture_manifest());
    let granted = |engine: &mut Engine| take_inbox(engine).len();

    // 1 is admitted; 3 and 4 wait behind the missing 2 and are not dropped as duplicates.
    let receipts = deliver_receipts(
        &mut engine,
        vec![
            reward(INSTANCE, 1),
            reward(INSTANCE, 3),
            reward(INSTANCE, 4),
        ],
    );
    assert_eq!(
        codes(&receipts),
        [ReceiptCode::DeferredOrder, ReceiptCode::DeferredOrder]
    );
    assert_eq!(mark(&engine, INSTANCE), Some(1));
    // 2 arrives later; the re-injected 3 and 4 follow: each is granted exactly once.
    deliver(
        &mut engine,
        vec![
            reward(INSTANCE, 2),
            reward(INSTANCE, 3),
            reward(INSTANCE, 4),
        ],
    );
    assert_eq!(
        (mark(&engine, INSTANCE), granted(&mut engine)),
        (Some(4), 4)
    );
    deliver(&mut engine, vec![reward(INSTANCE, 3), reward(INSTANCE, 4)]);
    assert_eq!(granted(&mut engine), 0);

    // A deferral at one seq stops every later seq of that instance in the same step, even
    // when capacity returns within it (the inbox is drained between steps only).
    fill_inbox(&mut engine, 63);
    let at = mark(&engine, INSTANCE).unwrap();
    let receipts = deliver_receipts(
        &mut engine,
        vec![
            reward(INSTANCE, at + 1),
            reward(INSTANCE, at + 2),
            reward(INSTANCE, at + 3),
        ],
    );
    assert_eq!(
        codes(&receipts),
        [ReceiptCode::DeferredCapacity, ReceiptCode::DeferredOrder]
    );
    assert_eq!(mark(&engine, INSTANCE), Some(at + 1));

    // A seq gap that the journal floor closes: 7 cannot pass the missing 6 until the floor
    // says the journal no longer holds 5 and 6.
    let mut engine = started(fixture_manifest());
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 7)]);
    assert_eq!(codes(&receipts), [ReceiptCode::DeferredOrder]);
    let receipts = deliver_receipts(&mut engine, vec![floor(INSTANCE, 6)]);
    assert_eq!(codes(&receipts), [ReceiptCode::FloorRaised]);
    assert_eq!(mark(&engine, INSTANCE), Some(6));
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 7)]);
    assert!(receipts.is_empty());
    assert_eq!(mark(&engine, INSTANCE), Some(7));
    // A floor at or below the mark is a no-op, as is one for an unmarked instance at 0;
    // the floor does not count as an admission.
    let serial = state(&engine).ledger.admission_serial;
    let receipts = deliver_receipts(&mut engine, vec![floor(INSTANCE, 3), floor(OTHER, 0)]);
    assert!(receipts.is_empty());
    assert_eq!(
        (mark(&engine, INSTANCE), mark(&engine, OTHER)),
        (Some(7), None)
    );
    assert_eq!(state(&engine).ledger.admission_serial, serial);
    assert_eq!(granted(&mut engine), 2);
}
