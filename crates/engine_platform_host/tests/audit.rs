//! PS-10: adversarial cases against the exactly-once driver (`docs/audits/ps-10-exactly-once.md`).
//! Each test names what it attacks. Prefixes: `ei425_` (the superseded-redelivery seq gap),
//! `ei438_` (the restorable-slot surface), `cadence_` (MobileCore's journal cadence), `lane_`
//! (the D9 lane through `before_step`).
mod support;
use engine_core::input_contexts::capture_reset_message;
use engine_core::{InputMessage, InputState};
use engine_platform::durable::DurableView;
use engine_platform::wire::*;
use engine_platform_host::host::budget::{Lane, MAX_PLATFORM_BYTES, Offer};
use engine_platform_host::port::ProviderEvent;
use engine_platform_host::{HostFact, Lifecycle, PlatformHost, transaction_id};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use support::*;

/// The journal as last written by the rig (after writing any pending image).
fn journal_of(rig: &mut Rig) -> Value {
    rig.persist();
    serde_json::from_slice(rig.saved_journal.as_ref().expect("a journal")).unwrap()
}
fn seqs(journal: &Value) -> Vec<u64> {
    journal["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["seq"].as_u64())
        .collect()
}
fn rewards_in(journal: &Value) -> usize {
    journal["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["body"]["type"] == "ad_reward")
        .count()
}
fn view_at(instance: uuid::Uuid, mark: u64) -> DurableView {
    DurableView {
        instance_marks: BTreeMap::from([(instance, mark)]),
        ..DurableView::default()
    }
}
fn floors(rig: &Rig) -> Vec<u64> {
    rig.carried
        .iter()
        .filter_map(|m| match &m.message {
            HostMessage::JournalFloor(f) => Some(f.seq),
            _ => None,
        })
        .collect()
}
/// Ask for a feast show and return its id and unit.
fn show(rig: &mut Rig) -> (u64, String) {
    rig.step(&["ask_feast"]).unwrap();
    let dispatch = rig.script.dispatches().last().cloned().expect("dispatch");
    (
        dispatch.id,
        dispatch.params["unit_id"].as_str().unwrap().to_owned(),
    )
}

// ---- J1 per show (EI-442) -------------------------------------------------------------------

/// A mediation adapter forwards one show's reward three times: twice at once, once after the
/// 2,000 ms hold, and once more to a new process after a kill. One journal entry, one grant.
#[test]
fn reward_repeated_for_one_show_grants_once() {
    let mut rig = Rig::attached(Platform::Ios);
    let (id, unit) = show(&mut rig);
    rig.script.queue(ev::presented(id));
    rig.script.queue(ev::reward(id, &unit));
    rig.script.queue(ev::reward(id, &unit));
    rig.tick();
    rig.persist();
    rig.script.queue(ev::dismissed(id));
    rig.ticks(2);
    rig.wait(3_000);
    rig.script.queue(ev::reward(id, &unit));
    rig.settle();
    rig.step(&["drain"]).unwrap();
    assert_eq!(rig.coins(), 10, "one show, one reward");
    assert_eq!(rig.carried_rewards(), [1]);
    assert_eq!(rewards_in(&journal_of(&mut rig)), 1);
    // Killed and relaunched on the same world: the new process never dispatched the show.
    let Rig {
        engine,
        saved_journal,
        ..
    } = rig;
    let mut next = Rig::with(config(Platform::Ios), saved_journal, engine);
    next.start();
    next.script.queue(ev::reward(id, &unit));
    next.settle();
    next.step(&["drain"]).unwrap();
    assert_eq!(next.coins(), 10, "nothing granted again after the kill");
    assert_eq!(rewards_in(&journal_of(&mut next)), 1);
}

// ---- EI-425 ---------------------------------------------------------------------------------

/// The journal of a game whose seq 5 was superseded by a redelivery: entries `[4, 6]`, with
/// the older progress slot at mark 3. Returns the journal bytes and the install instance.
fn journal_with_a_hole_at_5() -> (Vec<u8>, uuid::Uuid) {
    let mut first = Rig::attached(Platform::Ios);
    for _ in 0..3 {
        earn_reward(&mut first);
    }
    let instance = first.host.instance();
    // The older progress slot holds mark 3; the journal compacts 1..3.
    first.commit(0);
    // A reward (seq 4) and an unfinished purchase (seq 5) after that save.
    earn_reward(&mut first);
    first
        .script
        .queue(ev::purchase("7001", "com.fixture.coin_pack"));
    first.pump();
    first.persist();
    assert_eq!(seqs(&journal_of(&mut first)), [4, 5]);

    // A new game in the next process: floored at the head (5); the store redelivers 7001,
    // which becomes seq 6 and replaces seq 5.
    let mut fresh = Rig::with(
        config(Platform::Ios),
        first.saved_journal.clone(),
        engine(false),
    );
    fresh
        .script
        .queue(ev::purchase("7001", "com.fixture.coin_pack"));
    fresh.start();
    assert_eq!(floors(&fresh), [5]);
    assert_eq!(seqs(&journal_of(&mut fresh)), [4, 6], "a hole at seq 5");
    (fresh.saved_journal.clone().unwrap(), instance)
}

/// A redelivery after a fresh world's floor re-journals a transaction under a new seq and
/// drops the old entry (J11). A world restored below that hole, with a retained grant under it,
/// must not stall on `deferred_order`: every grant above its mark arrives, each once.
#[test]
fn ei425_superseded_redelivery_gap_is_floored() {
    let (journal, instance) = journal_with_a_hole_at_5();

    // The player continues the older slot (mark 3): seq 4, then the hole, then seq 6.
    let mut old = Rig::with(
        config(Platform::Ios),
        Some(journal),
        engine_with_mark(instance, 3),
    );
    old.start();
    assert_eq!(old.carried_rewards(), [4]);
    assert_eq!(floors(&old), [5], "the hole is floored explicitly");
    assert_eq!(old.view().mark(&instance), Some(6));
    assert_eq!(
        old.view().transaction_state(&transaction_id("7001")),
        Some(TxState::Granted)
    );
    old.step(&["drain"]).unwrap();
    assert_eq!(old.coins(), 110, "the reward and the purchase, each once");
    // A later reward in that timeline is not stuck behind the hole either.
    earn_reward(&mut old);
    assert_eq!(old.coins(), 120);
    assert_eq!(old.view().mark(&instance), Some(7));
}

/// EI-425 / J9: the gap floor never passes a grant that can still defer. Mark 3, journal
/// `[4, 6]`. The inbox has three free slots, enough in the driver's count for reward 4 (1) and
/// purchase 6 (2); three `purchases.revoked` facts ahead of them in the same lane take all
/// three (the driver's free count does not see them), and reward 4 defers
/// (`deferred_capacity`). A floor at 5 in that step would raise the mark past reward 4, which
/// would then never be offered again: an ad reward lost for good.
#[test]
fn ei425_gap_floor_never_passes_a_deferred_grant() {
    let (journal, instance) = journal_with_a_hole_at_5();

    // A world at mark 3 holding three granted transactions (t1..t3, from another install
    // instance) and a full inbox, so the journal waits.
    let mut engine = engine_with_mark(instance, 3);
    let other = uuid::Uuid::from_u128(0x0123);
    let session = uuid::Uuid::from_u128(0xfeed);
    let mut seq = 0;
    let mut send = |engine: &mut engine_core::Engine, message: HostMessage| {
        seq += 1;
        let input = InputState {
            actions: BTreeMap::new(),
            messages: vec![message.to_input_message(session, Some((other, seq)))],
        };
        engine.step(input).expect("grant from the other instance");
    };
    let reward = || {
        HostMessage::AdsReward(AdsReward {
            request: None,
            placement: "feast".into(),
        })
    };
    for store_id in ["t1", "t2", "t3"] {
        let tx = ev::transaction(store_id, "com.fixture.coin_pack");
        send(
            &mut engine,
            HostMessage::PurchasesTransaction(PurchasesTransaction {
                request: None,
                transaction: Transaction {
                    id: transaction_id(store_id),
                    original_id: transaction_id(store_id),
                    product: Some("coin_pack".into()),
                    store_product: tx.store_product,
                    quantity: 1,
                    purchased_utc_ms: tx.purchased_utc_ms,
                    environment: tx.environment,
                    verification: tx.verification,
                    ownership: tx.ownership,
                    revoked_utc_ms: None,
                    revocation: None,
                    revoked_percent_milli: None,
                },
            }),
        );
    }
    let free =
        |engine: &engine_core::Engine| engine_platform::view(engine.world()).unwrap().inbox_free();
    while free(&engine) > 0 {
        send(&mut engine, reward());
    }

    let mut old = Rig::with(config(Platform::Ios), Some(journal), engine);
    old.start();
    assert_eq!(
        old.view().mark(&instance),
        Some(3),
        "a full inbox holds the journal"
    );
    // The game drains, then three slots are left free: the driver now counts three free
    // slots at the start of the next step, in which the store also revokes t1..t3.
    old.step(&["drain"]).unwrap();
    while free(&old.engine) > 3 {
        send(&mut old.engine, reward());
    }
    for store_id in ["t1", "t2", "t3"] {
        let mut revoked = ev::transaction(store_id, "com.fixture.coin_pack");
        revoked.revoked_utc_ms = Some(1_790_000_500_000);
        old.script
            .queue(ProviderEvent::PurchasesTransaction(revoked));
    }
    old.tick();
    assert_eq!(
        old.lane_kinds(),
        [
            "purchases.revoked",
            "purchases.revoked",
            "purchases.revoked",
            "ads.reward"
        ],
        "the revocations, then reward 4 and nothing that could floor past it"
    );
    assert_eq!(
        old.view().inbox_free(),
        0,
        "the revocations took all three slots"
    );
    assert_eq!(
        old.view().mark(&instance),
        Some(3),
        "reward 4 is unadmitted"
    );
    assert!(
        floors(&old).is_empty(),
        "no floor reaches the hole while reward 4 is unadmitted: {:?}",
        floors(&old)
    );

    // The game drains the inbox: reward 4 is admitted, then the hole is floored for 6.
    old.step(&["drain"]).unwrap();
    let before = old.coins();
    old.ticks(6);
    assert_eq!(old.view().mark(&instance), Some(6));
    assert_eq!(floors(&old), [5], "the hole is floored once reward 4 is in");
    old.step(&["drain"]).unwrap();
    assert_eq!(
        old.coins() - before,
        110,
        "the deferred reward and the purchase, each granted once"
    );
}

// ---- EI-438 surface -------------------------------------------------------------------------

/// `restorable_slots` twice in one process (a restart or a new game), the second with a
/// lower view: the set is replaced, never kept stale-high, and nothing above the lower mark
/// compacts afterwards.
#[test]
fn ei438_restorable_slots_twice_with_a_lower_view_replaces_the_mark() {
    let mut rig = Rig::without_launch_set(config(Platform::Ios), None, engine(false));
    rig.start();
    for _ in 0..3 {
        earn_reward(&mut rig);
    }
    let instance = rig.host.instance();
    rig.host
        .restorable_slots(&[(0, &view_at(instance, 2))])
        .unwrap();
    let journal = journal_of(&mut rig);
    assert_eq!(journal["slots"], json!({"0": 2}));
    assert_eq!(seqs(&journal), [3], "compacted up to the listed mark");
    rig.host
        .restorable_slots(&[(0, &view_at(instance, 1))])
        .unwrap();
    let journal = journal_of(&mut rig);
    assert_eq!(journal["slots"], json!({"0": 1}), "replaced, not kept high");
    assert_eq!(seqs(&journal), [3]);
    // A save job at the running world's mark cannot compact past the lower slot.
    rig.commit(1);
    let journal = journal_of(&mut rig);
    assert_eq!(journal["slots"], json!({"0": 1, "1": 3}));
    assert_eq!(seqs(&journal), [3]);
    // A world at mark 2 (what slot 0 could hold after a restore) still gets seq 3, once.
    let mut restored = Rig::with(
        config(Platform::Ios),
        rig.saved_journal.clone(),
        engine_with_mark(instance, 2),
    );
    restored.start();
    assert_eq!(restored.carried_rewards(), [3]);
    assert!(floors(&restored).is_empty());
}

/// `slot_retired` before and after `committed`: retiring a slot that was never reported changes
/// nothing; retiring the lowest reported slot lets the journal compact to the next one.
#[test]
fn ei438_slot_retired_before_and_after_committed() {
    let mut rig = Rig::attached(Platform::Ios);
    for _ in 0..3 {
        earn_reward(&mut rig);
    }
    let instance = rig.host.instance();
    // Before any `committed`: nothing retained, nothing compacts.
    rig.host.slot_retired(2);
    assert_eq!(seqs(&journal_of(&mut rig)), [1, 2, 3]);
    rig.host
        .committed(&[(0, &view_at(instance, 3)), (1, &view_at(instance, 1))])
        .unwrap();
    let journal = journal_of(&mut rig);
    assert_eq!(journal["slots"], json!({"0": 3, "1": 1}));
    assert_eq!(seqs(&journal), [2, 3], "bounded by the lowest slot");
    // A slot that was never reported: no change.
    rig.host.slot_retired(3);
    assert_eq!(seqs(&journal_of(&mut rig)), [2, 3]);
    // The lowest slot is gone: compaction moves to the next one.
    rig.host.slot_retired(1);
    let journal = journal_of(&mut rig);
    assert_eq!(journal["slots"], json!({"0": 3}));
    assert!(seqs(&journal).is_empty());
    // The last slot is gone: an unreported reward is never compacted.
    rig.host.slot_retired(0);
    earn_reward(&mut rig);
    rig.host.slot_retired(0);
    let journal = journal_of(&mut rig);
    assert_eq!(journal["slots"], json!({}));
    assert_eq!(seqs(&journal), [4]);
}

/// A launch killed before its first poll never called `restorable_slots`: even a `committed`
/// (which a host must not send first) compacts nothing, and the next launch re-injects
/// everything above the slot it actually restores.
#[test]
fn ei438_kill_before_first_poll_compacts_nothing() {
    let mut rig = Rig::without_launch_set(config(Platform::Ios), None, engine(false));
    rig.start();
    earn_reward(&mut rig);
    earn_reward(&mut rig);
    let instance = rig.host.instance();
    rig.host.committed(&[(0, &view_at(instance, 2))]).unwrap();
    let journal = journal_of(&mut rig);
    assert_eq!(
        seqs(&journal),
        [1, 2],
        "the gate is closed before the launch set"
    );
    // Killed; the slot on disk actually holds mark 0 (its write never finished).
    let mut next = Rig::with(
        config(Platform::Ios),
        rig.saved_journal.clone(),
        engine_with_mark(instance, 0),
    );
    next.start();
    assert_eq!(next.carried_rewards(), [1, 2]);
    next.step(&["drain"]).unwrap();
    assert_eq!(next.coins(), 20);
}

// ---- MobileCore's journal cadence (MH-07 R3 f) ---------------------------------------------

/// MobileCore writes the journal only right after a save job is enqueued (every 10 s of ACTIVE
/// time and every exit from ACTIVE), after `restorable_slots` and after each `committed`. This
/// replays that call pattern around one rewarded show and measures how long the journaled
/// reward waits before it is injectable.
///
/// * The driver offers the write in the same `pump` that journaled the reward (B5 needs no more).
/// * While ACTIVE, the reward waits for the next autosave: up to one 10 s interval.
/// * Outside ACTIVE no job is enqueued, so the wait has no bound, and a kill in that window
///   loses the reward: ad networks do not redeliver. Filed against MH-09a (see the audit).
#[test]
fn cadence_reward_waits_for_the_next_save_job() {
    const AUTOSAVE_MS: u64 = 10_000;
    let mut rig = Rig::attached(Platform::Ios);
    // MobileCore's cadence starts here: `persist` only where MobileCore writes.
    let mut active_ms = 0u64;
    let mut next_autosave = AUTOSAVE_MS;
    let frame = |rig: &mut Rig, active_ms: &mut u64, next_autosave: &mut u64| {
        rig.pump();
        rig.tick();
        *active_ms += 16;
        if *active_ms >= *next_autosave {
            rig.persist();
            *next_autosave = *active_ms + AUTOSAVE_MS;
        }
    };
    // ACTIVE: a show is rewarded right after an autosave (the worst phase).
    let (id, unit) = show(&mut rig);
    while active_ms + 16 < next_autosave {
        frame(&mut rig, &mut active_ms, &mut next_autosave);
    }
    frame(&mut rig, &mut active_ms, &mut next_autosave);
    rig.script.queue(ev::presented(id));
    rig.script.queue(ev::reward(id, &unit));
    rig.script.queue(ev::dismissed(id));
    let journaled_at = active_ms;
    let mut waited = None;
    for _ in 0..2_000 {
        frame(&mut rig, &mut active_ms, &mut next_autosave);
        if !rig.carried_rewards().is_empty() {
            waited = Some(active_ms - journaled_at);
            break;
        }
    }
    let waited = waited.expect("granted within the run");
    eprintln!("cadence: ACTIVE reward injectable after {waited} ms of ACTIVE time");
    assert!(
        waited > AUTOSAVE_MS - 100 && waited <= AUTOSAVE_MS + 32,
        "{waited}"
    );

    // Leaving ACTIVE enqueues one job (the journal is written); then the app is OBSCURED by an
    // ad overlay, and the reward arrives in a `pump` while no tick runs.
    let (id, unit) = show(&mut rig);
    rig.host.host_fact(HostFact::Lifecycle(Lifecycle::Obscured));
    rig.persist();
    let disk_before = rig.saved_journal.clone();
    rig.script.queue(ev::presented(id));
    rig.script.queue(ev::reward(id, &unit));
    rig.pump();
    // The driver is ready for B5 at once: the image holding the reward is offered now.
    let offered = rig
        .host
        .take_journal_write()
        .expect("offered in the same pump");
    let offered: Value = serde_json::from_slice(&offered.bytes).unwrap();
    assert_eq!(rewards_in(&offered), 2);
    // MobileCore takes no image while OBSCURED: ten minutes of pumps later the disk is unchanged.
    for _ in 0..(600_000 / 16) {
        rig.ms += 16;
        rig.host.pump(rig.engine.world(), rig.ms).unwrap();
    }
    assert_eq!(
        rig.saved_journal, disk_before,
        "nothing written outside ACTIVE"
    );
    // A kill now: the next process reads the disk image, which lacks the reward.
    let disk: Value = serde_json::from_slice(disk_before.as_ref().unwrap()).unwrap();
    assert_eq!(
        rewards_in(&disk),
        1,
        "the second reward dies with the process"
    );
    eprintln!("cadence: OBSCURED/BACKGROUND reward: no write for 600000 ms; lost on a kill");
}

// ---- D9 lane (I11) through the driver --------------------------------------------------------

/// The maximal action map, the capture reset, a burst of queued facts, then a maximal UI frame:
/// `before_step` adds at most 8 messages and 16 KiB, every lane validates, and the engine takes
/// every step.
#[test]
fn lane_maximal_actions_reset_platform_and_ui_through_before_step() {
    let long_action = |i: usize| format!("{:a<96}", format!("action_{i:03}_"));
    let mut builder = fixture_builder(false);
    for i in 0..128 {
        builder
            .register_action(&long_action(i), "A maximal action name", 0., 1.)
            .unwrap();
    }
    let engine = builder.build(scene(), 1).unwrap();
    let mut rig = Rig::with(config(Platform::Ios), None, engine);
    rig.start();
    // 40 facts, and large remote-config values (each `remote_config.snapshot` near 2 KiB).
    for i in 0..40 {
        let authorization = if i % 2 == 0 {
            NotifAuth::Authorized
        } else {
            NotifAuth::Denied
        };
        rig.script
            .queue(ProviderEvent::NotificationsStatus(NotificationsStatus {
                authorization,
            }));
    }
    let mut delivered = 0;
    for _ in 0..12 {
        rig.ms += 16;
        let mut input = InputState::default();
        for i in 0..128 {
            input.actions.insert(long_action(i), 1.);
        }
        input.messages.push(capture_reset_message());
        input.validate().unwrap();
        let before = input.messages.len();
        rig.host
            .before_step(rig.engine.world(), &mut input, rig.ms)
            .unwrap();
        let platform = &input.messages[before..];
        assert!(platform.len() <= 8, "{}", platform.len());
        let bytes: usize = platform
            .iter()
            .map(|m| serde_json::to_vec(&m.payload).unwrap().len())
            .sum();
        assert!(bytes <= MAX_PLATFORM_BYTES, "{bytes}");
        delivered += platform.len();
        input.validate().unwrap();
        // A maximal UI frame takes whatever remains.
        let mut ui = 0;
        while ui < 23 {
            input.messages.push(InputMessage {
                channel: "game.ui_drag@1".into(),
                entity: OWNER.into(),
                payload: json!({"x": ui, "pad": "p".repeat(1_700)}),
            });
            if input.validate().is_err() {
                input.messages.pop();
                break;
            }
            ui += 1;
        }
        input.validate().unwrap();
        rig.engine.step(input).unwrap();
        rig.host.after_step(rig.engine.world(), rig.ms).unwrap();
    }
    assert!(delivered >= 40, "{delivered}");
}

/// The platform caps themselves, against literals: whatever the configured budget, at most
/// 8 messages, and at most 16,384 payload bytes (a batch one byte over is `Full`). The I11
/// lane tests compare against the constants, so they pass with either cap raised by one.
#[test]
fn lane_platform_caps_are_8_messages_and_16_kib() {
    let sized = |n: usize| InputMessage {
        channel: "game.pad@1".into(),
        entity: OWNER.into(),
        payload: json!({"p": "x".repeat(n - 8)}),
    };
    assert_eq!(serde_json::to_vec(&sized(100).payload).unwrap().len(), 100);
    let mut input = InputState::default();
    let mut lane = Lane::new(&mut input, u8::MAX);
    for _ in 0..8 {
        assert_eq!(lane.offer(sized(10)), Offer::Taken);
    }
    assert_eq!(lane.offer(sized(10)), Offer::Full, "a ninth message");
    let mut input = InputState::default();
    let mut lane = Lane::new(&mut input, 8);
    for _ in 0..7 {
        assert_eq!(lane.offer(sized(2_048)), Offer::Taken);
    }
    assert_eq!(lane.offer(sized(2_049)), Offer::Full, "16,385 bytes");
    assert_eq!(lane.offer(sized(2_048)), Offer::Taken, "16,384 bytes");
}

// ---- D10, clock edges, a corrupt journal ----------------------------------------------------

/// D10: a store id that is itself `h:` plus 64 hex characters passes the charset rule unchanged
/// and equals the derived id of a long token. Both name one simulation transaction, which is
/// granted once. (No supported store emits both forms: StoreKit ids are decimal, Play tokens are
/// always hashed.)
#[test]
fn d10_hash_form_collision_grants_once() {
    let token = "t".repeat(200);
    let derived = transaction_id(&token);
    assert_eq!(derived.len(), 66);
    assert_eq!(
        transaction_id(&derived),
        derived,
        "the hash form maps to itself"
    );
    let mut rig = Rig::attached(Platform::Android);
    rig.script.queue(ev::purchase(&token, "coin_pack"));
    rig.script.queue(ev::purchase(&derived, "coin_pack"));
    rig.pump();
    rig.persist();
    rig.settle();
    rig.step(&["drain"]).unwrap();
    assert!(rig.coins() <= 100, "granted at most once: {}", rig.coins());
}

/// Clock edges: backwards by more than 10 minutes, a boot change, `utc_offset_min` at ±840, a
/// sample at 2^53 − 1. Every step is taken; nothing faults.
#[test]
fn clock_edges_never_fault_a_step() {
    let mut rig = Rig::attached(Platform::Ios);
    let base = clock(1_790_000_000_000, 5_000);
    let samples = [
        ClockSample {
            utc_ms: base.utc_ms - 11 * 60_000,
            monotonic_ms: 6_000,
            ..base
        },
        ClockSample {
            boot: Some(uuid::Uuid::from_u128(0xb008)),
            monotonic_ms: 10,
            ..base
        },
        ClockSample {
            utc_offset_min: 840,
            monotonic_ms: 20,
            ..base
        },
        ClockSample {
            utc_offset_min: -840,
            monotonic_ms: 30,
            ..base
        },
        ClockSample {
            utc_ms: MAX_INT,
            monotonic_ms: MAX_INT,
            ..base
        },
    ];
    for sample in samples {
        rig.host.host_fact(HostFact::Clock(sample));
        rig.ticks(3);
    }
    rig.settle();
    assert!(rig.view().session().is_some());
}

/// J1: an unreadable journal starts a new instance (an accepted limit); the old instance's
/// entries are not carried into it.
#[test]
fn corrupt_journal_starts_a_new_instance() {
    let mut rig = Rig::attached(Platform::Ios);
    earn_reward(&mut rig);
    let old = rig.host.instance();
    let mut bytes = rig.saved_journal.clone().unwrap();
    let cut = bytes.len() / 2;
    bytes.truncate(cut);
    // A real host passes fresh entropy to every process.
    let mut cfg = config(Platform::Ios);
    cfg.entropy = [9; 16];
    let (provider, _script) = ScriptProvider::new();
    let mut host = PlatformHost::new(cfg, Some(bytes), Box::new(provider)).unwrap();
    assert_ne!(host.instance(), old);
    host.restorable_slots(&[]).unwrap();
    // Nothing of the old instance is carried: a fresh journal has nothing to write yet.
    assert!(host.take_journal_write().is_none());
}
