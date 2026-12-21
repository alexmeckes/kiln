//! The 17 crash and replay windows of the contract, from the simulation's side with
//! hand-built lanes (`engine_platform_host` runs the same cases against the real driver and `DeviceLife`).
//!
//! The fixture game pays coins for what it takes from the inbox (`grants::credit`), so
//! "granted once" reads as a total in the game's own progress, which a durable save
//! carries together with the platform section. A crash is dropping the engine and
//! building a fresh one from the last save (or from nothing).
#[path = "support/grants.rs"]
mod grants;
#[path = "support/probe.rs"]
mod probe;
mod support;

use engine_core::{Engine, SystemDescriptor};
use engine_platform::api;
use engine_platform::manifest::PlatformManifest;
use engine_platform::state::{InboxItem, RequestId};
use engine_platform::wire::*;
use grants::*;
use support::*;
use uuid::Uuid;

const OTHER_INSTANCE: Uuid = Uuid::from_u128(0xa000_0000_0001);

/// A new process of the same install: build from `save`, attach a session.
fn relaunch(manifest: &PlatformManifest, save: &engine_core::progress::ProgressSave) -> Engine {
    let mut engine = restored(manifest.clone(), save);
    open_session(&mut engine);
    engine
}
fn grants_taken(items: &[InboxItem]) -> usize {
    items
        .iter()
        .filter(|item| matches!(item, InboxItem::Grant(_)))
        .count()
}
fn show(engine: &mut Engine) -> RequestId {
    probe::probe(engine, |world| {
        api::request(
            world,
            PlatformRequest::AdsShow {
                format: AdFormat::Rewarded,
                placement: "feast".into(),
            },
            None,
        )
        .expect("request")
    })
}

/// The reward callback died before the journal persisted: the host never sends anything.
/// Nothing is granted, and no later fact invents a grant.
#[test]
fn cw01_reward_lost_before_journal_persist() {
    let mut engine = started(fixture_manifest());
    for _ in 0..3 {
        deliver(&mut engine, vec![]);
    }
    assert_eq!(credit(&mut engine), []);
    assert_eq!((coins(&engine), mark(&engine, INSTANCE)), (0, Some(0)));
    // The next reward the journal does persist takes the next seq and grants once.
    deliver(&mut engine, vec![reward(INSTANCE, 1), reward(INSTANCE, 1)]);
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    assert_eq!(coins(&engine), 10);
}

/// The journal holds the reward but the process died before injection: `attach` re-injects
/// it right after the session message of the next process, and it grants once.
#[test]
fn cw02_journaled_reward_reinjected_at_attach() {
    let manifest = fixture_manifest();
    let mut engine = probe::engine(manifest.clone());
    let attach = vec![
        message(
            &HostMessage::Session(session_info(INSTANCE, &[])),
            SESSION,
            None,
        ),
        reward(INSTANCE, 1),
    ];
    deliver(&mut engine, attach);
    assert_eq!(mark(&engine, INSTANCE), Some(1));
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    // The injection loop sends it again at the next step: a duplicate.
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(codes(&receipts), [ReceiptCode::Duplicate]);
    assert_eq!(coins(&engine), 10);
}

/// Granted in the simulation, the process died before any durable save: the last save has
/// the lower mark, so the entry is re-injected and the player gets it once.
#[test]
fn cw03_granted_unsaved_reinjected_once() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    let last_save = save(&engine);
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    assert_eq!(coins(&engine), 10);
    drop(engine);

    let mut engine = relaunch(&manifest, &last_save);
    assert_eq!((coins(&engine), mark(&engine, INSTANCE)), (0, Some(0)));
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    assert_eq!(coins(&engine), 10);
    // Another injection of the same entry changes nothing.
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(credit(&mut engine), []);
    assert_eq!(coins(&engine), 10);
}

/// The save is durable but the journal never marked the entry committed: the restored
/// world's mark covers it, so J2 does not re-inject it, and an injection anyway is a
/// duplicate. The save's view is what a later commit would use.
#[test]
fn cw04_saved_before_commit_not_regranted() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    let view = engine_platform::durable::durable_view(engine.world()).expect("view");
    let last_save = save(&engine);
    drop(engine);

    assert_eq!(view.instance_marks[&INSTANCE], 1);
    let mut engine = relaunch(&manifest, &last_save);
    assert_eq!(mark(&engine, INSTANCE), Some(1));
    assert_eq!(coins(&engine), 10);
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(codes(&receipts), [ReceiptCode::Duplicate]);
    assert_eq!((coins(&engine), credit(&mut engine)), (10, vec![]));
}

/// The store callback died before the journal: no message, no grant. The store redelivers
/// the unfinished transaction at the next launch under a new seq; its id is not in the
/// ledger, so it grants once, and a further redelivery is `already_granted`.
#[test]
fn cw05_store_callback_before_journal_redelivered() {
    let mut engine = started(fixture_manifest());
    deliver(&mut engine, vec![]);
    assert_eq!(credit(&mut engine), []);
    assert_eq!(tx_state(&engine, "t1"), None);

    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 1, transaction("t1", Some("coin_pack")))],
    );
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    assert_eq!(coins(&engine), 100);
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(INSTANCE, 2, transaction("t1", Some("coin_pack")))],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::AlreadyGranted]);
    assert_eq!((credit(&mut engine), coins(&engine)), (vec![], 100));
}

/// Granted and saved, the process died before the finish: the redelivered transaction is
/// `already_granted`, its finish stays queued once, and `purchases.finished` completes it.
#[test]
fn cw06_saved_before_finish_already_granted() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    deliver(
        &mut engine,
        vec![purchase(
            INSTANCE,
            1,
            transaction("t1", Some("remove_wait")),
        )],
    );
    credit(&mut engine);
    let last_save = save(&engine);
    drop(engine);

    let mut engine = relaunch(&manifest, &last_save);
    let view = engine_platform::durable::durable_view(engine.world()).expect("view");
    assert_eq!(view.finish_queue, ["t1"]);
    assert_eq!(view.transactions["t1"], TxState::Granted);
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(
            INSTANCE,
            2,
            transaction("t1", Some("remove_wait")),
        )],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::AlreadyGranted]);
    assert_eq!(platform(&engine).ledger.finish_queue, ["t1"]);
    assert_eq!(credit(&mut engine), []);
    assert_eq!(coins(&engine), 100);
    deliver(&mut engine, vec![finished("t1")]);
    assert_eq!(tx_state(&engine, "t1"), Some(TxState::Finished));
    assert!(platform(&engine).ledger.finish_queue.is_empty());
}

/// The store finished the transaction but the crash came before `purchases.finished` was
/// injected: the journal says finished and `attach` injects it. Resent every step, it is
/// idempotent.
#[test]
fn cw07_finished_injected_at_attach() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 1, transaction("t1", Some("coin_pack")))],
    );
    credit(&mut engine);
    let last_save = save(&engine);
    drop(engine);

    let mut engine = restored(manifest, &last_save);
    deliver(
        &mut engine,
        vec![
            message(
                &HostMessage::Session(session_info(INSTANCE, &[])),
                SESSION,
                None,
            ),
            finished("t1"),
        ],
    );
    assert_eq!(tx_state(&engine, "t1"), Some(TxState::Finished));
    assert!(platform(&engine).ledger.finish_queue.is_empty());
    deliver(&mut engine, vec![finished("t1")]);
    assert_eq!(tx_state(&engine, "t1"), Some(TxState::Finished));
    assert_eq!(coins(&engine), 100);
}

/// The player loads an older save after a consumable finished: the retained journal entry
/// above the old mark is re-granted (it was paid for). A non-consumable returns through
/// its entitlement as well.
#[test]
fn cw08_older_save_regrants_retained_consumable() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    let older = save(&engine);
    deliver(
        &mut engine,
        vec![
            purchase(INSTANCE, 1, transaction("c1", Some("coin_pack"))),
            purchase(INSTANCE, 2, transaction("n1", Some("remove_wait"))),
        ],
    );
    credit(&mut engine);
    deliver(&mut engine, vec![finished("c1"), finished("n1")]);
    assert_eq!(coins(&engine), 200);
    drop(engine);

    // The older save has neither entry; the journal retained both above its mark of 0.
    let mut engine = relaunch(&manifest, &older);
    assert_eq!((coins(&engine), tx_state(&engine, "c1")), (0, None));
    let receipts = deliver_receipts(
        &mut engine,
        vec![
            purchase(INSTANCE, 1, transaction("c1", Some("coin_pack"))),
            purchase(INSTANCE, 2, transaction("n1", Some("remove_wait"))),
        ],
    );
    assert!(receipts.is_empty());
    assert_eq!(grants_taken(&credit(&mut engine)), 2);
    assert_eq!(coins(&engine), 200);
    assert!(engine_platform::monetization::entitled(
        platform(&engine),
        "remove_wait"
    ));
}

/// An exact checkpoint restored with pending requests: the next `host.session` interrupts
/// them, and the ledger, restored with the checkpoint, treats grants as before.
#[test]
fn cw09_exact_restore_interrupts_requests() {
    let mut engine = started(fixture_manifest());
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    let id = show(&mut engine);
    let checkpoint = engine.checkpoint().expect("checkpoint");
    deliver(&mut engine, vec![reward(INSTANCE, 2)]);
    engine.restore(checkpoint).expect("restore");

    assert!(record(&engine, id.0).unwrap().pending());
    assert_eq!(mark(&engine, INSTANCE), Some(1));
    let second = Uuid::from_u128(0x5e55_1012);
    send(
        &mut engine,
        second,
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
    assert_eq!(outcome(&engine, id.0), Some(&Outcome::Interrupted));
    // Grants are unaffected by the restore: 1 was taken in, 2 is re-injected once.
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 1), reward(INSTANCE, 2)]);
    assert_eq!(codes(&receipts), [ReceiptCode::Duplicate]);
    assert_eq!(grants_taken(&credit(&mut engine)), 2);
}

/// Replay, scenario or tape: the same lane gives the same events, grants and state, and
/// the platform produces no side effect of its own (requests and effects are state).
#[test]
fn cw10_replay_has_no_side_effects() {
    let lane = || {
        vec![
            vec![message(
                &HostMessage::Session(session_info(INSTANCE, &[])),
                SESSION,
                None,
            )],
            vec![
                reward(INSTANCE, 1),
                purchase(INSTANCE, 2, transaction("t1", Some("remove_wait"))),
            ],
            vec![reward(INSTANCE, 3), finished("t1")],
            vec![reward(INSTANCE, 3), floor(OTHER_INSTANCE, 9)],
        ]
    };
    let run = || {
        let mut engine = probe::engine(fixture_manifest());
        let mut hashes = Vec::new();
        for messages in lane() {
            deliver(&mut engine, messages);
            hashes.push(state_hash(&engine));
        }
        (engine, hashes)
    };
    let (first, first_hashes) = run();
    let (second, second_hashes) = run();
    assert_eq!(first_hashes, second_hashes);
    assert_eq!(platform(&first).inbox, platform(&second).inbox);
    assert_eq!(platform(&first).ledger, platform(&second).ledger);
    // The grants it replays are real state, and nothing was dispatched to a provider: no
    // request exists.
    // Two rewards, the purchase and its entitlement change.
    assert_eq!(platform(&first).inbox.items.len(), 4);
    assert!(platform(&first).requests.records.is_empty());
    // The only effects are the rate-limited receipt events, identical in both runs.
    assert_eq!(platform(&first).effects, platform(&second).effects);
    assert!(
        platform(&first)
            .effects
            .entries
            .iter()
            .all(|entry| matches!(entry.effect, Effect::PlatformReceipt { .. }))
    );
}

/// An app update makes the exact slot incompatible: the restore takes the progress slot.
/// Anything the slot lacks re-injects (the journal compacts only below every retained
/// slot's mark), so it is granted once.
#[test]
fn cw11_update_falls_back_to_progress_slot() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    credit(&mut engine);
    let progress_slot = save(&engine);
    let exact_slot = engine.checkpoint().expect("checkpoint");
    deliver(&mut engine, vec![reward(INSTANCE, 2), reward(INSTANCE, 3)]);
    credit(&mut engine);
    assert_eq!(coins(&engine), 30);
    drop(engine);

    // The updated build declares another product: its catalog differs, so the exact
    // checkpoint cannot be restored into it.
    let mut updated = manifest.clone();
    updated.products.push(engine_platform::manifest::Product {
        key: "mega_pack".into(),
        kind: engine_platform::manifest::ProductKind::Consumable,
        max_quantity: 10,
    });
    let mut engine = probe::engine(updated.clone());
    assert!(engine.restore(exact_slot).is_err());
    drop(engine);

    let mut engine = relaunch(&updated, &progress_slot);
    assert_eq!((coins(&engine), mark(&engine, INSTANCE)), (10, Some(1)));
    let receipts = deliver_receipts(
        &mut engine,
        vec![
            reward(INSTANCE, 1),
            reward(INSTANCE, 2),
            reward(INSTANCE, 3),
        ],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::Duplicate]);
    assert_eq!(grants_taken(&credit(&mut engine)), 2);
    assert_eq!(coins(&engine), 30);
}

/// A cloud save adopted on another device: only this device's entries above the adopted
/// mark re-inject; a gap gets `journal.floor` (J9); a save with no mark for this install
/// is a new world; redelivered transactions dedupe by id.
#[test]
fn cw12_cloud_adopt_gap_floor() {
    let manifest = fixture_manifest();
    // The adopted save carries this install's mark at 2 and a granted transaction.
    let mut origin = started(manifest.clone());
    deliver(
        &mut origin,
        vec![
            reward(INSTANCE, 1),
            purchase(INSTANCE, 2, transaction("t1", Some("coin_pack"))),
        ],
    );
    credit(&mut origin);
    let adopted = save(&origin);
    drop(origin);

    let mut engine = relaunch(&manifest, &adopted);
    // Compaction left the journal starting at 5: 5 cannot pass the missing 3 and 4 until
    // `attach` floors the world at 4.
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 5)]);
    assert_eq!(codes(&receipts), [ReceiptCode::DeferredOrder]);
    let receipts = deliver_receipts(
        &mut engine,
        vec![floor(INSTANCE, 4), reward(INSTANCE, 5), reward(INSTANCE, 6)],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::FloorRaised]);
    assert_eq!(mark(&engine, INSTANCE), Some(6));
    assert_eq!(grants_taken(&credit(&mut engine)), 2);
    // The store redelivers t1 under a seq above the mark: deduped by id.
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(INSTANCE, 7, transaction("t1", Some("coin_pack")))],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::AlreadyGranted]);
    assert_eq!(coins(&engine), 130);

    // A save with no mark for this install is a new world: the journal head is the floor.
    let mut foreign = relaunch(&manifest, &adopted);
    let newcomer = Uuid::from_u128(0xa000_0000_0002);
    let receipts = deliver_receipts(&mut foreign, vec![floor(newcomer, 9), reward(newcomer, 10)]);
    assert_eq!(codes(&receipts), [ReceiptCode::FloorRaised]);
    assert_eq!(mark(&foreign, newcomer), Some(10));
    let receipts = deliver_receipts(&mut foreign, vec![reward(newcomer, 4)]);
    assert_eq!(codes(&receipts), [ReceiptCode::Duplicate]);
}

/// App data cleared or reinstalled: journal and saves are gone. `purchases.restore` and a
/// complete entitlements snapshot recover the non-consumable; consumables are lost.
#[test]
fn cw13_reinstall_restores_non_consumables() {
    let mut engine = probe::engine(fixture_manifest());
    let fresh_install = Uuid::from_u128(0xfeed_0001);
    send(
        &mut engine,
        SESSION,
        &HostMessage::Session(session_info(fresh_install, &[])),
    );
    // No journal entry, no callback: no grant, and the consumable is simply gone.
    deliver(&mut engine, vec![]);
    assert_eq!(credit(&mut engine), []);
    assert!(!engine_platform::monetization::entitled(
        platform(&engine),
        "remove_wait"
    ));

    let restore = probe::probe(&mut engine, |world| {
        api::request(world, PlatformRequest::PurchasesRestore {}, None).expect("restore")
    });
    deliver(
        &mut engine,
        vec![
            entitlements(true, 0, &[("remove_wait", EntState::Active)]),
            message(
                &HostMessage::RequestResult {
                    request: restore.0,
                    outcome: Outcome::Completed {
                        restored: Some(1),
                        consent: None,
                        att: None,
                        authorization: None,
                        changed: None,
                        shared: None,
                        preparation_hash: None,
                    },
                },
                SESSION,
                None,
            ),
        ],
    );
    assert!(engine_platform::monetization::entitled(
        platform(&engine),
        "remove_wait"
    ));
    assert!(matches!(
        outcome(&engine, restore.0),
        Some(Outcome::Completed {
            restored: Some(1),
            ..
        })
    ));
    assert_eq!(
        credit(&mut engine),
        [InboxItem::EntitlementChanged {
            product: "remove_wait".into(),
            state: EntState::Active
        }]
    );
    assert_eq!(coins(&engine), 0);
}

/// The step faults after the game took a grant: the runtime is quarantined and never saved,
/// so the grant is redelivered at the next launch and granted once.
#[test]
fn cw14_fault_after_take_redelivered() {
    let manifest = fixture_manifest();
    let mut builder = probe::builder(manifest.clone());
    builder
        .register_action("boom", "Fault after taking the inbox", 0., 1.)
        .expect("action");
    builder
        .add_system(SystemDescriptor::new("test.boom"), |world, tick| {
            if tick.input.action("boom") > 0. {
                let _ = api::take_inbox(world);
                return Err("boom".to_string());
            }
            Ok(())
        })
        .expect("system");
    let mut engine = builder.build(scene(), 1).expect("engine");
    open_session(&mut engine);
    let last_save = save(&engine);
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    assert!(engine.step(input(vec![], &["boom"])).is_err());
    // A faulted runtime cannot be captured, so the commit barrier never fires.
    let error = engine.capture_progress("faulted").unwrap_err();
    assert_eq!(error.code, "progress_runtime_faulted");
    drop(engine);

    let mut engine = relaunch(&manifest, &last_save);
    assert_eq!(mark(&engine, INSTANCE), Some(0));
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    assert_eq!(coins(&engine), 10);
}

/// No save exists (a new game or a recovery restart): `attach` floors the world at the
/// journal head. Journaled rewards are not carried into the new game; an unfinished store
/// transaction still reaches it under a new seq and grants once.
#[test]
fn cw15_fresh_world_starts_at_journal_head() {
    let mut engine = probe::engine(fixture_manifest());
    // The journal's next seq is 8: the floor says everything up to 7 is not this world's.
    deliver(
        &mut engine,
        vec![
            floor(INSTANCE, 7),
            message(
                &HostMessage::Session(session_info(INSTANCE, &[])),
                SESSION,
                None,
            ),
        ],
    );
    assert_eq!(mark(&engine, INSTANCE), Some(7));
    let receipts = deliver_receipts(&mut engine, vec![reward(INSTANCE, 3), reward(INSTANCE, 7)]);
    assert_eq!(
        codes(&receipts),
        [ReceiptCode::Duplicate, ReceiptCode::Duplicate]
    );
    assert_eq!(credit(&mut engine), []);
    // The store redelivers the unfinished transaction under the next seq.
    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 8, transaction("t1", Some("coin_pack")))],
    );
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    assert_eq!(coins(&engine), 100);
}

/// A purchase of a product this build does not declare is `Unknown` and never finished;
/// the redelivery in an updated build that declares it grants it once.
#[test]
fn cw16_unknown_product_granted_after_update() {
    let full = fixture_manifest();
    let mut old_build = full.clone();
    old_build
        .products
        .retain(|product| product.key != "coin_pack");
    let mut engine = started(old_build.clone());
    let receipts = deliver_receipts(
        &mut engine,
        vec![purchase(INSTANCE, 1, transaction("t1", Some("coin_pack")))],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::UnknownProduct]);
    assert_eq!(tx_state(&engine, "t1"), Some(TxState::Unknown));
    assert!(platform(&engine).ledger.finish_queue.is_empty());
    assert_eq!(credit(&mut engine), []);
    let old_save = save(&engine);
    drop(engine);

    // The updated build reads the old save (durable progress survives updates).
    let mut engine = relaunch(&full, &old_save);
    assert_eq!(tx_state(&engine, "t1"), Some(TxState::Unknown));
    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 2, transaction("t1", Some("coin_pack")))],
    );
    assert_eq!(tx_state(&engine, "t1"), Some(TxState::Granted));
    assert_eq!(platform(&engine).ledger.finish_queue, ["t1"]);
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    assert_eq!(coins(&engine), 100);
    deliver(
        &mut engine,
        vec![purchase(INSTANCE, 3, transaction("t1", Some("coin_pack")))],
    );
    assert_eq!(credit(&mut engine), []);
    assert_eq!(coins(&engine), 100);
}

/// A reward journaled by a process that died before `closed`: the new session interrupts
/// the old request, and the reward is granted once with no `request` reference.
#[test]
fn cw17_previous_process_reward_granted_without_request() {
    let manifest = fixture_manifest();
    let mut engine = started(manifest.clone());
    let id = show(&mut engine);
    assert!(record(&engine, id.0).unwrap().pending());
    let last_save = save(&engine);
    drop(engine);

    // The new process restores the save, which does not hold the request, then the
    // journal re-injects the reward the old process never saw closed.
    let mut engine = relaunch(&manifest, &last_save);
    assert!(record(&engine, id.0).is_none());
    deliver(&mut engine, vec![reward(INSTANCE, 1)]);
    assert_eq!(
        credit(&mut engine),
        [InboxItem::Grant(engine_platform::state::Grant::AdReward {
            placement: "feast".into(),
            request: None
        })]
    );
    assert_eq!(coins(&engine), 10);

    // Within one runtime the same holds: the new session interrupts the old request, and a
    // reward that names it is granted with the reference dropped.
    let mut engine = started(manifest.clone());
    let id = show(&mut engine);
    send(
        &mut engine,
        Uuid::from_u128(0x5e55_1012),
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
    assert_eq!(outcome(&engine, id.0), Some(&Outcome::Interrupted));
    let receipts = deliver_receipts(
        &mut engine,
        vec![reward_at(INSTANCE, 1, "feast", Some(id.0))],
    );
    assert_eq!(codes(&receipts), [ReceiptCode::RequestReferenceDropped]);
    assert_eq!(grants_taken(&credit(&mut engine)), 1);
    assert_eq!(coins(&engine), 10);

    // A reward the old process admitted against its request and still held uncollected at
    // capture also arrives without the reference: the new process numbers its requests
    // from 1 again, so the old id would name the new process's first request.
    let mut engine = started(manifest.clone());
    let id = show(&mut engine);
    deliver(
        &mut engine,
        vec![reward_at(INSTANCE, 1, "feast", Some(id.0))],
    );
    assert_eq!(
        platform(&engine).inbox.items[0].item,
        InboxItem::Grant(engine_platform::state::Grant::AdReward {
            placement: "feast".into(),
            request: Some(id.0)
        })
    );
    let last_save = save(&engine);
    drop(engine);
    let mut engine = relaunch(&manifest, &last_save);
    assert_eq!(show(&mut engine), id);
    assert_eq!(
        credit(&mut engine),
        [InboxItem::Grant(engine_platform::state::Grant::AdReward {
            placement: "feast".into(),
            request: None
        })]
    );
    assert_eq!(coins(&engine), 10);
}
