//! The 19 crash and replay windows of `docs/platform-services.md`, each a fixed
//! `DeviceLife` schedule around the real driver (`engine_platform` runs the same rows with hand-built
//! lanes on the simulation side).
//!
//! Timeline of the default device (`policy()`, rewarded ads at 5 ticks of latency): a
//! `Press("ask_feast")` at tick T dispatches the show in that frame, the reward callback
//! arrives at T + 6 and is journaled and persisted in that frame, the step of T + 7 injects
//! it. A purchase pressed at T reaches the app at T + 21; the store has recorded it at T.
//! A world with no mark for this install is a new game (J9), so every window that expects a
//! re-injection first writes a progress save (`ProgressSave` at tick 3) whose world holds
//! the install's mark.
#[path = "support/life.rs"]
mod life;
mod support;
use engine_platform::wire::{HostMessage, Outcome, TxState};
use engine_platform_host::bindings::{Bindings, Channel};
use engine_platform_host::mock::{LifeEvent, LifeReport, MockHost, Restore, drive};
use engine_platform_host::{HostConfig, HostMode, PlatformHost};
use life::*;
use serde_json::Value;

const TX1: &str = "mock-tx-1";

fn clean(report: &LifeReport) {
    assert!(report.violations.is_empty(), "{:#?}", report.violations);
}

fn journal_entries(life: &engine_platform_host::mock::DeviceLife) -> Vec<Value> {
    let bytes = life.storage().journal.as_deref().expect("a journal");
    let value: Value = serde_json::from_slice(bytes).expect("journal json");
    value["entries"].as_array().cloned().unwrap_or_default()
}

#[test]
fn cw01_reward_lost_before_journal_persist() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "ask_feast"),
        at(16, LifeEvent::KillBeforeJournalPersist),
        press(80, "drain"),
    ];
    let report = device.run(&schedule, 120).expect("run");
    clean(&report);
    // The callback arrived and the process died before the journal write persisted: the
    // reward is gone, and the SDK never redelivers it.
    assert_eq!(report.rewards_granted, 0);
    assert_eq!(coins(&device), 0);
    assert!(journal_entries(&device).is_empty());
    assert_eq!(report.restores, [Restore::Fresh, Restore::Progress(0)]);
}

#[test]
fn cw02_journaled_reward_reinjected_at_attach() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "ask_feast"),
        at(16, LifeEvent::KillAfterPersistBeforeInject),
        press(80, "drain"),
    ];
    let report = device.run(&schedule, 120).expect("run");
    clean(&report);
    assert_eq!(report.rewards_granted, 1, "granted once");
    assert_eq!(report.lineage_rewards, 1);
    assert_eq!(coins(&device), 10);
}

#[test]
fn cw03_granted_unsaved_reinjected_once() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "ask_feast"),
        press(30, "drain"),
        at(40, LifeEvent::Kill),
        press(80, "drain"),
    ];
    let report = device.run(&schedule, 120).expect("run");
    clean(&report);
    // Once in the timeline that died with the process, once in the one restored from the
    // save with the lower mark; never twice in one.
    assert_eq!(report.rewards_granted, 2);
    assert_eq!(report.lineage_rewards, 1);
    assert_eq!(coins(&device), 10);
}

#[test]
fn cw04_saved_before_commit_not_regranted() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "ask_feast"),
        press(30, "drain"),
        at(40, LifeEvent::ProgressSaveKilledBeforeCommit),
        press(80, "drain"),
    ];
    let report = device.run(&schedule, 120).expect("run");
    clean(&report);
    // The slot is durable but the journal never marked it committed: the restored world's
    // mark already covers the entry, so nothing is injected again.
    assert_eq!(report.rewards_granted, 1);
    assert_eq!(coins(&device), 10);
    assert_eq!(report.restores, [Restore::Fresh, Restore::Progress(1)]);
}

#[test]
fn cw05_store_callback_before_journal_redelivered() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "buy_pack"),
        at(31, LifeEvent::KillBeforeJournalPersist),
        press(100, "drain"),
    ];
    let report = device.run(&schedule, 140).expect("run");
    clean(&report);
    // The store had recorded the purchase; the lost callback comes again under a new seq.
    assert_eq!(report.grants_per_transaction.get(TX1), Some(&1));
    assert_eq!(coins(&device), 100);
    assert_eq!(report.finishes, [TX1]);
}

#[test]
fn cw06_saved_before_finish_already_granted() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "buy_pack"),
        press(60, "drain"),
        at(70, LifeEvent::ProgressSave),
        // The save committed and asked the store to finish; the process dies before the
        // store's next poll.
        at(71, LifeEvent::Kill),
    ];
    let report = device.run(&schedule, 140).expect("run");
    clean(&report);
    assert_eq!(
        report.grants_per_transaction.get(TX1),
        Some(&1),
        "not granted again"
    );
    assert_eq!(coins(&device), 100);
    assert_eq!(
        report.finishes,
        [TX1],
        "finished once: the relaunched driver finishes it from the journal at attach (EI-440)"
    );
    assert_eq!(tx_state(&device, TX1), Some(TxState::Finished));
}

#[test]
fn cw07_finished_injected_at_attach() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "buy_pack"),
        press(60, "drain"),
        at(70, LifeEvent::ProgressSave),
        // The store finished it and the journal says so; the step that injects
        // `purchases.finished` never ran.
        at(71, LifeEvent::KillAfterPersistBeforeInject),
    ];
    device.advance(&schedule, 90).expect("advance");
    assert_eq!(device.store().finished(), [TX1]);
    assert_eq!(tx_state(&device, TX1), Some(TxState::Finished));
    let report = device.run(&[], 0).expect("settle");
    clean(&report);
    assert_eq!(report.finishes, [TX1]);
}

#[test]
fn cw08_older_save_regrants_retained_consumable() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "buy_pack"),
        press(60, "drain"),
        at(70, LifeEvent::ProgressSave),
        at(100, LifeEvent::RollbackPrevious),
        press(160, "drain"),
    ];
    let report = device.run(&schedule, 200).expect("run");
    clean(&report);
    // Paid for, finished at the store, and the player loads the older save: the retained
    // journal entry grants it again in the restored timeline.
    assert_eq!(report.grants_per_transaction.get(TX1), Some(&2));
    assert_eq!(device.lineage().transactions.get(TX1), Some(&1));
    assert_eq!(coins(&device), 100);
    assert_eq!(report.finishes, [TX1], "the store finished it once");
    assert_eq!(report.restores, [Restore::Fresh, Restore::Progress(0)]);
}

#[test]
fn cw09_exact_restore_interrupts_requests() {
    let mut device = life(policy());
    let schedule = vec![
        press(5, "ask_feast"),
        press(14, "drain"),
        press(30, "ask_feast"),
        at(33, LifeEvent::ExactSave),
        at(34, LifeEvent::Kill),
    ];
    let report = device.run(&schedule, 80).expect("run");
    clean(&report);
    assert_eq!(report.restores, [Restore::Fresh, Restore::Exact]);
    // The show of the old session is `interrupted` in the new one; the earlier grant stands.
    assert!(
        fixture(&device)
            .results
            .iter()
            .any(|(id, outcome)| *id == 2 && *outcome == Outcome::Interrupted),
        "{:?}",
        fixture(&device).results
    );
    assert_eq!(coins(&device), 10);
    assert_eq!(report.rewards_granted, 1);
}

/// Replay takes the platform messages a mock run recorded and drives no provider.
#[test]
fn cw10_replay_has_no_side_effects() {
    use engine_core::InputState;
    use engine_platform::wire::Platform;
    let frame = |actions: &[&str]| InputState {
        actions: actions.iter().map(|a| ((*a).to_owned(), 1.)).collect(),
        messages: Vec::new(),
    };
    let mut frames = vec![InputState::default(); 120];
    frames[5] = frame(&["ask_feast"]);
    frames[40] = frame(&["buy_pack"]);
    frames[50] = frame(&["drain"]);
    frames[90] = frame(&["drain"]);

    let mut live = support::engine(false);
    let mut host = MockHost::new(policy(), Bindings::default(), Channel::Lab).expect("host");
    host.attach(&live, support::launch()).expect("attach");
    let report = drive(&mut live, &mut host, 120, &frames).expect("drive");
    assert!(
        report.dispatched.len() >= 2,
        "the live run dispatched the show and the purchase"
    );
    let live_hash = live.snapshot().expect("snapshot").state_hash;

    // Replay: the same engine, the tape's input with the recorded platform messages merged in.
    let (provider, handle) =
        engine_platform_host::mock::MockProvider::new(policy()).expect("provider");
    let mut cfg: HostConfig = support::config(Platform::Mock);
    cfg.mode = HostMode::Replay;
    cfg.bindings = Bindings::default();
    let mut replay_host = PlatformHost::new(cfg, None, Box::new(provider)).expect("replay host");
    let mut replayed = support::engine(false);
    replay_host
        .attach(replayed.world(), support::launch())
        .expect("attach");
    for (index, game) in frames.iter().enumerate() {
        let mut input = game.clone();
        if let Some((_, recorded)) = report.injected.iter().find(|(i, _)| *i == index as u64) {
            input.messages.extend(recorded.iter().cloned());
        }
        let before = input.messages.len();
        let ms = engine_platform_host::mock::host_ms_of_tick(index as u64);
        replay_host
            .before_step(replayed.world(), &mut input, ms)
            .expect("before_step");
        assert_eq!(input.messages.len(), before, "replay appends nothing");
        replayed.step(input).expect("replayed step");
        replay_host
            .after_step(replayed.world(), ms)
            .expect("after_step");
    }
    assert!(
        handle.calls().is_empty(),
        "replay touched the provider: {:?}",
        handle.calls()
    );
    assert!(replay_host.request_log().is_empty());
    assert_eq!(
        replayed.snapshot().expect("snapshot").state_hash,
        live_hash,
        "the tape reproduces the mock run"
    );
}

#[test]
fn cw11_update_falls_back_to_progress_slot() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "ask_feast"),
        press(30, "drain"),
        at(40, LifeEvent::ProgressSave),
        press(50, "ask_feast"),
        press(75, "drain"),
        at(78, LifeEvent::ExactSave),
        at(80, LifeEvent::AppUpdate { to_build: 1 }),
        press(130, "drain"),
    ];
    let report = device.run(&schedule, 170).expect("run");
    clean(&report);
    // The exact slot belongs to the old build; the newest progress slot restores, and the
    // reward its mark does not cover is injected again: granted once in the new timeline.
    assert_eq!(report.restores, [Restore::Fresh, Restore::Progress(1)]);
    assert_eq!(report.rewards_granted, 3);
    assert_eq!(report.lineage_rewards, 2);
    assert_eq!(coins(&device), 20);
    assert_eq!(device.device().build, 1);
}

#[test]
fn cw12_cloud_adopt_gap_floor() {
    // A save with no mark for this install is a new world (J9): this device's journaled
    // rewards are not carried into it.
    let mut other = life({
        let mut p = policy();
        p.host.seed = 2;
        p
    });
    other
        .run(
            &[
                press(10, "ask_feast"),
                press(30, "drain"),
                at(40, LifeEvent::ProgressSave),
            ],
            80,
        )
        .expect("other device");
    let foreign = other
        .storage()
        .slots
        .iter()
        .flatten()
        .next()
        .expect("a save")
        .save
        .clone();

    let mut device = life(policy());
    device
        .advance(&[press(10, "ask_feast"), press(30, "drain")], 60)
        .expect("earn");
    assert_eq!(coins(&device), 10);
    device.adopt_cloud(foreign).expect("adopt");
    device
        .advance(&[press(10 + 60, "ask_feast"), press(100, "drain")], 80)
        .expect("play on");
    let report = device.run(&[], 0).expect("settle");
    clean(&report);
    // The other device's coins, plus only the reward earned after the adoption (seq 2).
    assert_eq!(coins(&device), 20);
    assert_eq!(report.lineage_rewards, 1);

    // A gap: the adopted save's mark is below the journal's lowest retained seq, and the
    // driver floors the world instead of stalling on the missing seqs.
    let mut device = life(policy()).with_trace();
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "ask_feast"),
        press(30, "drain"),
        at(40, LifeEvent::ProgressSave),
        at(45, LifeEvent::RetireSlot(0)),
        press(50, "ask_feast"),
        press(70, "ask_bonus"),
        press(90, "drain"),
        at(95, LifeEvent::ProgressSave),
    ];
    device.advance(&schedule, 100).expect("advance");
    // The first save is gone from the device but a copy arrives from the cloud.
    let entries = journal_entries(&device);
    assert!(
        entries
            .iter()
            .all(|e| e["seq"].as_u64().is_some_and(|s| s >= 2)),
        "seq 1 was compacted: {entries:#?}"
    );
    // A copy of this install's own first save (same seed, hence the same instance).
    let mut twin = life(policy());
    twin.advance(&[at(3, LifeEvent::ProgressSave)], 10)
        .expect("twin");
    let old_save = twin.storage().slots[0].as_ref().expect("slot").save.clone();
    assert_eq!(twin.instance(), device.instance(), "the same install");
    device.adopt_cloud(old_save).expect("adopt");
    device
        .advance(&[press(140, "drain")], 60)
        .expect("after adopt");
    let floors: Vec<u64> = device
        .trace()
        .iter()
        .filter(|c| c.launch == 2)
        .filter_map(|c| match &c.message.message {
            HostMessage::JournalFloor(f) => Some(f.seq),
            _ => None,
        })
        .collect();
    assert_eq!(floors, [1], "the gap below the journal got a floor");
    let report = device.run(&[], 0).expect("settle");
    clean(&report);
    assert_eq!(
        mark(&device),
        Some(3),
        "no stall: every retained grant was admitted"
    );
}

#[test]
fn cw13_reinstall_restores_non_consumables() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "buy_remove"),
        press(40, "drain"),
        press(50, "buy_pack"),
        press(90, "drain"),
        at(100, LifeEvent::ProgressSave),
        at(130, LifeEvent::Reinstall),
    ];
    device.advance(&schedule, 120).expect("before");
    let before = device.instance().expect("instance");
    assert_eq!(device.store().owned(), ["mock.remove_wait"]);
    assert_eq!(coins(&device), 100);
    device.advance(&schedule, 100).expect("after");
    let report = device.run(&[], 0).expect("settle");
    clean(&report);
    assert_ne!(
        device.instance().expect("instance"),
        before,
        "a new install"
    );
    assert_eq!(*report.restores.last().expect("restore"), Restore::Fresh);
    // The store restores the non-consumable; the consumable is gone with the data.
    assert!(engine_platform::api::entitled(
        device.engine().expect("process").world(),
        "remove_wait"
    ));
    assert_eq!(coins(&device), 0);
}

#[test]
fn cw14_fault_after_take_redelivered() {
    let mut device = life(policy());
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "ask_feast"),
        // The game takes the reward (step 17 admitted it), then a step faults while it asks
        // for another show: the runtime is quarantined, never saved, and the new request is
        // never dispatched (J8, checked by the harness).
        press(20, "ask_bonus"),
        press(20, "boom"),
        press(80, "drain"),
    ];
    let report = device.run(&schedule, 120).expect("run");
    clean(&report);
    assert_eq!(report.restores, [Restore::Fresh, Restore::Progress(0)]);
    assert_eq!(
        report.rewards_granted, 2,
        "once before the fault, once after the relaunch"
    );
    assert_eq!(report.lineage_rewards, 1);
    assert_eq!(coins(&device), 10);
}

#[test]
fn cw15_fresh_world_starts_at_journal_head() {
    let mut device = life(policy());
    let schedule = vec![
        press(10, "ask_feast"),
        press(30, "drain"),
        press(40, "buy_pack"),
        press(75, "drain"),
        // No save exists: a recovery restart.
        at(90, LifeEvent::Kill),
        press(140, "drain"),
    ];
    let report = device.run(&schedule, 180).expect("run");
    clean(&report);
    assert_eq!(report.restores, [Restore::Fresh, Restore::Fresh]);
    // The journaled reward is not carried into the new game; the unfinished purchase is
    // redelivered by the store and granted once there.
    assert_eq!(report.lineage_rewards, 0);
    assert_eq!(report.grants_per_transaction.get(TX1), Some(&2));
    assert_eq!(device.lineage().transactions.get(TX1), Some(&1));
    assert_eq!(coins(&device), 100);
}

#[test]
fn cw16_unknown_product_granted_after_update() {
    let mut policy = policy();
    policy
        .purchases
        .deliver_unsolicited
        .push(engine_platform_host::mock::Unsolicited {
            at: 20,
            product: "future_pack".to_owned(),
            quantity: 1,
        });
    let mut device = pack_life(policy);
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        at(60, LifeEvent::ProgressSave),
        at(70, LifeEvent::AppUpdate { to_build: 1 }),
        press(130, "drain"),
    ];
    device.advance(&schedule, 65).expect("old build");
    // This build does not declare the product: recorded Unknown, never finished.
    assert_eq!(tx_state(&device, TX1), Some(TxState::Unknown));
    assert_eq!(device.store().unfinished(), [TX1]);
    assert!(device.store().finished().is_empty());
    device.advance(&schedule, 100).expect("updated build");
    let report = device.run(&[], 0).expect("settle");
    clean(&report);
    // The updated build declares it: the redelivery grants it once, then it is finished.
    assert_eq!(report.grants_per_transaction.get(TX1), Some(&1));
    assert_eq!(coins(&device), 100);
    assert_eq!(report.finishes, [TX1]);
    assert_eq!(device.device().build, 1);
}

#[test]
fn cw17_previous_process_reward_granted_without_request() {
    let mut device = life(policy()).with_trace();
    let schedule = vec![
        press(10, "ask_feast"),
        // The show is pending in the checkpoint; the reward is journaled by a process that
        // dies before `closed`.
        at(12, LifeEvent::ExactSave),
        at(16, LifeEvent::KillAfterPersistBeforeInject),
        press(80, "drain"),
    ];
    let report = device.run(&schedule, 120).expect("run");
    clean(&report);
    assert_eq!(report.restores, [Restore::Fresh, Restore::Exact]);
    let rewards: Vec<Option<u64>> = device
        .trace()
        .iter()
        .filter_map(|c| match &c.message.message {
            HostMessage::AdsReward(r) => Some(r.request),
            _ => None,
        })
        .collect();
    assert_eq!(rewards, [None], "granted once, with no request reference");
    assert_eq!(coins(&device), 10);
    assert!(
        fixture(&device)
            .results
            .iter()
            .any(|(id, outcome)| *id == 1 && *outcome == Outcome::Interrupted),
        "the old show is interrupted: {:?}",
        fixture(&device).results
    );
}

#[test]
fn cw18_unreported_slot_behind_exact_keeps_grants() {
    let mut device = life(policy());
    let schedule = vec![
        press(10, "ask_feast"),
        press(30, "drain"),
        // Progress and exact written in one job; the process dies before `committed`.
        at(40, LifeEvent::PairSaveKilledBeforeCommit),
        press(60, "ask_feast"),
        press(80, "ask_feast"),
        press(100, "drain"),
        at(110, LifeEvent::ProgressSave),
        at(130, LifeEvent::AppUpdate { to_build: 1 }),
        // The newest slot is unreadable: the update's restore falls back to the slot whose
        // commit was lost.
        at(150, LifeEvent::RollbackPrevious),
    ];
    let report = device.run(&schedule, 200).expect("run");
    clean(&report);
    assert_eq!(
        report.restores,
        [
            Restore::Fresh,
            Restore::Exact,
            Restore::Progress(1),
            Restore::Progress(0)
        ]
    );
    // The two grants earned after the kill survive the fallback and are granted once each
    // in the final timeline, with the first.
    assert_eq!(report.lineage_rewards, 3);
    assert_eq!(coins(&device), 10 * 3);
}

#[test]
fn cw19_rotated_copy_above_the_world_keeps_grants() {
    use engine_platform::wire::{HostKind, Platform};
    use support::{Rig, config, earn_reward, engine_from_progress};
    // Process 1: reward 1 and the save that holds it.
    let mut first = Rig::attached(Platform::Ios);
    earn_reward(&mut first);
    let s1 = first.engine.capture_progress("fixture").expect("capture");
    let view1 = first.durable();
    first.host.committed(&[(0, &view1)]).expect("committed");
    // Rewards 2 to 4, then the job that copies `auto` into `previous` and writes the new
    // `auto`, reported in one call.
    for _ in 0..3 {
        earn_reward(&mut first);
    }
    let _s4 = first.engine.capture_progress("fixture").expect("capture");
    let view4 = first.durable();
    first
        .host
        .committed(&[(1, &view1), (0, &view4)])
        .expect("job");
    first.persist();
    let journal = first.saved_journal.clone().expect("journal");
    let instance = first.host.instance();

    // Process 2: the stale exact slot restores a world at mark 1; both progress slots hold
    // mark 4.
    let mut rig = Rig::with(
        config(Platform::Ios),
        Some(journal),
        engine_from_progress(&s1),
    );
    rig.host
        .restorable_slots(&[(0, &view4), (1, &view4)])
        .expect("launch set");
    rig.start();
    assert_eq!(rig.view().mark(&instance), Some(4), "the world caught up");
    let granted = |rig: &Rig, seq: u64| {
        rig.carried
            .iter()
            .filter(|m| m.message.kind() == HostKind::AdsReward && m.seq == Some(seq))
            .count()
    };
    for seq in 2..=4 {
        assert_eq!(granted(&rig, seq), 1, "reward {seq} granted once");
    }
    assert!(
        rig.carried
            .iter()
            .all(|m| m.message.kind() != HostKind::JournalFloor),
        "no floor skipped a grant"
    );
}
