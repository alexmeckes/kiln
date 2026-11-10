//! The host journal rules J1 to J12 (`docs/platform-services.md`, "Host journal rules").
mod support;
use engine_platform::durable::DurableView;
use engine_platform::state::PlatformState;
use engine_platform::wire::*;
use engine_platform_host::port::{self, ProviderEvent};
use engine_platform_host::{HostFact, peek_live_ops};
use serde_json::json;
use std::collections::BTreeMap;
use support::*;

/// The `ads.reward` grants a lane carries.
fn rewards(rig: &Rig) -> Vec<u64> {
    rig.lane_messages()
        .into_iter()
        .filter(|m| m.message.kind() == HostKind::AdsReward)
        .filter_map(|m| m.seq)
        .collect()
}

fn started_show(rig: &mut Rig) -> (u64, String) {
    rig.step(&["ask_feast"]).unwrap();
    let dispatch = rig.script.dispatches().last().cloned().expect("dispatch");
    (
        dispatch.id,
        dispatch.params["unit_id"].as_str().unwrap().to_owned(),
    )
}

#[test]
fn j01_inject_only_after_persist() {
    let mut rig = Rig::attached(Platform::Ios);
    let (id, unit) = started_show(&mut rig);
    rig.script.queue(ev::reward(id, &unit));
    rig.tick();
    // Journaled, not persisted: nothing is injected, however many steps pass.
    rig.ticks(3);
    assert!(rewards(&rig).is_empty());
    let write = rig.host.take_journal_write().expect("a write is offered");
    // Written but not confirmed: still nothing.
    rig.tick();
    assert!(rewards(&rig).is_empty());
    rig.host.journal_persisted(write.version);
    rig.tick();
    assert_eq!(rewards(&rig), [1]);
    rig.tick();
    assert!(rewards(&rig).is_empty(), "granted once");
}

#[test]
fn j01_second_reward_for_same_show_dropped() {
    let mut rig = Rig::attached(Platform::Ios);
    let (id, unit) = started_show(&mut rig);
    rig.script.queue(ev::reward(id, &unit));
    rig.script.queue(ev::reward(id, &unit));
    rig.script.queue(ev::reward(id + 100, &unit));
    rig.tick();
    let journal = rig.journal_json().expect("write");
    assert_eq!(journal["entries"].as_array().unwrap().len(), 1);
    assert_eq!(journal["next_seq"], 2);
    let log = rig.host.host_log().join("\n");
    assert!(log.contains("repeated ads.reward"), "{log}");
    assert!(log.contains("never dispatched"), "{log}");
}

/// The `request` field of every `ads.reward` the steps carried.
fn carried_reward_requests(rig: &Rig) -> Vec<Option<u64>> {
    rig.carried
        .iter()
        .filter_map(|m| match &m.message {
            HostMessage::AdsReward(reward) => Some(reward.request),
            _ => None,
        })
        .collect()
}

#[test]
fn j01_late_reward_after_reattach_granted_once_without_request() {
    let mut rig = Rig::attached(Platform::Ios);
    let (id, unit) = started_show(&mut rig);
    rig.script.queue(ev::presented(id));
    rig.script.queue(ev::dismissed(id));
    rig.tick();
    // The same process attaches again (a runtime replacement or an exact restore) before
    // the reward arrives: this process still dispatched that show.
    rig.start();
    rig.script.queue(ev::reward(id, &unit));
    rig.tick();
    let journal = rig.journal_json().expect("the reward is journaled");
    assert_eq!(journal["entries"].as_array().unwrap().len(), 1);
    let log = rig.host.host_log().join("\n");
    assert!(!log.contains("never dispatched"), "{log}");
    rig.host
        .journal_persisted(rig.pending_write.take().unwrap());
    rig.ticks(3);
    assert_eq!(rig.carried_rewards(), [1]);
    assert_eq!(
        carried_reward_requests(&rig),
        [None],
        "no request reference"
    );
    rig.step(&["drain"]).unwrap();
    assert_eq!(rig.coins(), 10, "granted once");
    // The previous session's result never travels into the new one.
    assert!(
        !rig.carried.iter().any(|m| matches!(
            &m.message,
            HostMessage::RequestResult { request, outcome: Outcome::Closed { .. } } if *request == id
        )),
        "no closed result for the previous session's show"
    );
}

#[test]
fn j01_new_request_reusing_a_previous_show_id_wins() {
    let mut rig = Rig::attached(Platform::Ios);
    let (old, unit) = started_show(&mut rig);
    rig.script.queue(ev::presented(old));
    rig.script.queue(ev::dismissed(old));
    rig.tick();
    // A fresh world restarts the request serial, so its first request reuses the id.
    rig.engine = engine(false);
    rig.start();
    rig.step(&["buy_pack"]).unwrap();
    let id = rig.script.dispatches().last().unwrap().id;
    assert_eq!(id, old, "the fixture reuses the id");
    let log = rig.host.host_log().join("\n");
    assert!(log.contains(&format!("retired show {id}")), "{log}");
    // The new request's result reaches the new world.
    rig.script.queue(ev::result(id, Outcome::Cancelled));
    rig.ticks(2);
    assert_eq!(result_of(&rig, id), Some(Outcome::Cancelled));
    // A reward naming the retired show is no longer one this process dispatched.
    rig.script.queue(ev::reward(id, &unit));
    rig.tick();
    assert!(rig.journal_json().is_none(), "nothing journaled");
}

#[test]
fn j02_inject_above_mark_in_order() {
    let mut first = Rig::attached(Platform::Ios);
    for _ in 0..3 {
        earn_reward(&mut first);
    }
    let journal = first.saved_journal.clone().expect("journal");
    // A world that already holds seq 1 gets 2 and 3, in order, within the lane budget.
    let instance = first.host.instance();
    let mut rig = Rig::with(
        config(Platform::Ios),
        Some(journal),
        engine_with_mark(instance, 1),
    );
    rig.start();
    assert_eq!(rig.carried_rewards(), [2, 3]);
    rig.step(&["drain"]).unwrap();
    assert_eq!(rig.coins(), 20);
}

#[test]
fn j03_commit_on_progress_write_only() {
    let mut rig = Rig::attached(Platform::Android);
    rig.script.queue(ev::purchase("token-1", "coin_pack"));
    rig.pump();
    rig.persist();
    rig.ticks(2);
    rig.step(&["drain"]).unwrap();
    assert_eq!(rig.coins(), 100);
    // Granted in the world, but nothing durable: no finish, however long it takes.
    rig.wait(120_000);
    rig.ticks(3);
    assert!(rig.script.finishes().is_empty());
    // A progress write whose view does not list the id finishes nothing either.
    rig.host.committed(&[(0, &DurableView::default())]).unwrap();
    assert!(rig.script.finishes().is_empty());
    // Slots are 0 to 3.
    assert!(rig.host.committed(&[(4, &DurableView::default())]).is_err());
    // The durable progress save lists it: the store token is finished, consumed.
    rig.commit(0);
    assert_eq!(
        rig.script.finishes(),
        [port::Finish {
            store_transaction_id: "token-1".into(),
            consume: true
        }]
    );
}

#[test]
fn j04_finish_retry_and_reinject() {
    let mut rig = Rig::attached(Platform::Android);
    rig.script.queue(ev::purchase("token-2", "remove_wait"));
    rig.pump();
    rig.persist();
    rig.ticks(2);
    rig.step(&["drain"]).unwrap();
    rig.commit(0);
    let at = rig.ms;
    assert_eq!(rig.script.finishes().len(), 1);
    assert!(
        !rig.script.finishes()[0].consume,
        "a non-consumable is acknowledged"
    );
    // Unanswered: no retry before 60 s, one after.
    rig.ms = at + 59_000;
    rig.tick();
    assert_eq!(rig.script.finishes().len(), 1);
    rig.ms = at + 60_100;
    rig.tick();
    assert_eq!(rig.script.finishes().len(), 2);
    // Play's ITEM_NOT_OWNED is a failed finish: retried 60 s after the failure.
    rig.script
        .queue(ev::finish_failed("token-2", "ITEM_NOT_OWNED"));
    rig.tick();
    let failed_at = rig.ms;
    rig.ms = failed_at + 30_000;
    rig.tick();
    assert_eq!(rig.script.finishes().len(), 2);
    rig.ms = failed_at + 60_100;
    rig.tick();
    assert_eq!(rig.script.finishes().len(), 3);
    // The store answers: the entry is finished and `purchases.finished` is injected until
    // the ledger shows the id Finished. A faulted step carries it again.
    rig.script
        .queue(ev::finished("token-2", FinishStatus::UnknownTransaction));
    rig.pump();
    let mut carried = Vec::new();
    assert!(rig.step(&["bogus"]).is_err());
    carried.push(rig.lane_kinds());
    rig.tick();
    carried.push(rig.lane_kinds());
    rig.tick();
    carried.push(rig.lane_kinds());
    assert_eq!(
        carried,
        [
            vec!["purchases.finished"],
            vec!["purchases.finished"],
            Vec::<&str>::new()
        ]
    );
    assert_eq!(
        rig.view().transaction_state("token-2"),
        Some(TxState::Finished)
    );
    // The store still lists it unacknowledged (a stale Play cache): finished once more,
    // once per session.
    let before = rig.script.finishes().len();
    rig.script.queue(ev::purchase("token-2", "remove_wait"));
    rig.script.queue(ev::purchase("token-2", "remove_wait"));
    rig.tick();
    rig.tick();
    assert_eq!(rig.script.finishes().len(), before + 1);
    rig.attach();
    rig.script.queue(ev::purchase("token-2", "remove_wait"));
    rig.settle();
    assert_eq!(
        rig.script.finishes().len(),
        before + 2,
        "again in a later session"
    );
}

#[test]
fn j05_compact_below_every_slot() {
    let mut rig = Rig::attached(Platform::Ios);
    for _ in 0..3 {
        earn_reward(&mut rig);
    }
    let seqs = |rig: &mut Rig| -> Vec<u64> {
        rig.host.slot_retired(3);
        let journal = rig.journal_json().expect("write");
        journal["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["seq"].as_u64().unwrap())
            .collect()
    };
    let instance = rig.host.instance();
    let view = move |mark: u64| DurableView {
        instance_marks: BTreeMap::from([(instance, mark)]),
        ..DurableView::default()
    };
    rig.host.committed(&[(0, &view(3))]).unwrap();
    // Only slot 0 is retained: everything it covers compacts.
    assert!(seqs(&mut rig).is_empty());
    // Three more, then two slots with different marks.
    for _ in 0..3 {
        earn_reward(&mut rig);
    }
    rig.host.committed(&[(1, &view(4))]).unwrap();
    rig.host.committed(&[(0, &view(6))]).unwrap();
    assert_eq!(
        seqs(&mut rig),
        [5, 6],
        "nothing above the older slot's mark compacts"
    );
    rig.host.slot_retired(1);
    assert!(seqs(&mut rig).is_empty());
}

#[test]
fn j06_backlog_soft_and_hard_bounds() {
    let mut rig = Rig::attached(Platform::Ios);
    // 512 unfinished store transactions journaled (and not yet persisted, so none is
    // injected): the soft bound.
    for i in 0..512 {
        rig.script
            .queue(ev::purchase(&format!("t{i}"), "com.fixture.coin_pack"));
    }
    rig.pump();
    rig.script.clear();
    rig.step(&["ask_feast"]).unwrap();
    rig.step(&["buy_pack"]).unwrap();
    rig.ticks(2);
    assert!(
        rig.script.dispatches().is_empty(),
        "no request is dispatched at the soft bound"
    );
    let outcomes: Vec<_> = rig
        .fixture()
        .results
        .iter()
        .map(|(_, o)| o.clone())
        .collect();
    assert_eq!(
        outcomes,
        [
            Outcome::Failed {
                reason: FailReason::Backlog
            },
            Outcome::Failed {
                reason: FailReason::Backlog
            }
        ]
    );
    // An ad reward is always journaled, even at the soft bound.
    // The hard bound: 640 entries; later store callbacks are dropped, unjournaled.
    for i in 512..700 {
        rig.script
            .queue(ev::purchase(&format!("t{i}"), "com.fixture.coin_pack"));
    }
    rig.pump();
    let journal = rig.journal_json().expect("write");
    assert_eq!(journal["entries"].as_array().unwrap().len(), 640);
    assert_eq!(journal["next_seq"], 641);
    assert!(rig.host.host_log().join("\n").contains("hard bound"));
}

fn result_of(rig: &Rig, id: u64) -> Option<Outcome> {
    rig.fixture()
        .results
        .iter()
        .find(|(request, _)| *request == id)
        .map(|(_, outcome)| outcome.clone())
}

fn receipts(rig: &Rig) -> Vec<ReceiptCode> {
    rig.engine
        .world()
        .resource::<PlatformState>()
        .unwrap()
        .receipts
        .ring
        .iter()
        .map(|r| r.code)
        .collect()
}

#[test]
fn j07_reward_hold_and_late_reward() {
    let mut rig = Rig::attached(Platform::Ios);
    // No reward: `closed{rewarded: false}` only 2,000 ms after dismissal.
    let (id, unit) = started_show(&mut rig);
    rig.script.queue(ev::presented(id));
    rig.script.queue(ev::dismissed(id));
    rig.tick();
    let dismissed = rig.ms;
    rig.ms = dismissed + 1_900;
    rig.step(&["hold"]).unwrap();
    rig.step(&["hold"]).unwrap();
    assert!(rig.lane_kinds().is_empty());
    rig.ms = dismissed + 2_000;
    rig.step(&["hold"]).unwrap();
    assert_eq!(rig.lane_kinds(), ["request.result"]);
    rig.step(&["hold"]).unwrap();
    // The world keeps the record: the game has not taken the result yet.
    let closed = rig
        .view()
        .requests()
        .find(|r| r.id == id)
        .map(|r| r.state.clone());
    assert_eq!(
        closed,
        Some(engine_platform::state::RequestState::Done {
            outcome: Outcome::Closed { rewarded: false }
        })
    );
    // The reward arrives after the terminal result: still granted, as a late reward.
    rig.script.queue(ev::reward(id, &unit));
    rig.step(&["hold"]).unwrap();
    rig.persist();
    rig.step(&["hold"]).unwrap();
    rig.tick();
    assert_eq!(rig.carried_rewards(), [1]);
    assert!(receipts(&rig).contains(&ReceiptCode::LateReward));

    // A reward during the hold: grant first, then `closed{rewarded: true}`, in one step.
    let (id, unit) = started_show(&mut rig);
    rig.script.queue(ev::presented(id));
    rig.script.queue(ev::dismissed(id));
    rig.tick();
    let dismissed = rig.ms;
    rig.ms = dismissed + 1_000;
    rig.script.queue(ev::reward(id, &unit));
    rig.tick();
    assert_eq!(
        result_of(&rig, id),
        None,
        "not before the grant is persisted"
    );
    rig.persist();
    rig.tick();
    let order: Vec<_> = rig
        .lane_messages()
        .into_iter()
        .map(|m| match m.message {
            HostMessage::AdsReward(_) => "reward".to_owned(),
            HostMessage::RequestResult { outcome, .. } => format!("{outcome:?}"),
            other => other.kind().name().to_owned(),
        })
        .collect();
    assert_eq!(order, ["reward", "Closed { rewarded: true }"]);
}

#[test]
fn j07_missing_dismiss_resolves_after_foreground() {
    let mut rig = Rig::attached(Platform::Ios);
    let (id, unit) = started_show(&mut rig);
    rig.script.queue(ev::presented(id));
    rig.script.queue(ev::reward(id, &unit));
    rig.tick();
    // The ad is on screen: the host is OBSCURED until the surface clears.
    rig.script.queue(ev::surface_cleared(id));
    rig.tick();
    let cleared = rig.ms;
    rig.persist();
    rig.ms = cleared + 4_900;
    rig.ticks(2);
    assert_eq!(result_of(&rig, id), None, "5,000 ms have not passed");
    rig.ms = cleared + 5_000;
    rig.ticks(3);
    assert_eq!(
        result_of(&rig, id),
        Some(Outcome::Closed { rewarded: true })
    );
    assert!(
        rig.host
            .host_log()
            .join("\n")
            .contains("synthesized ads.dismissed")
    );
    // A real dismissal that arrives later is dropped.
    rig.script.queue(ev::dismissed(id));
    rig.tick();
    assert!(
        rig.host
            .host_log()
            .join("\n")
            .contains("late ads.dismissed")
    );
}

#[test]
fn j08_faulted_step_dispatches_nothing() {
    let mut rig = Rig::attached(Platform::Ios);
    rig.script.clear();
    // The engine faults inside the step that asked for an ad and emitted an event.
    assert!(rig.step(&["ask_feast", "event_level", "boom"]).is_err());
    assert!(rig.script.dispatches().is_empty());
    assert!(rig.script.effects().is_empty());
    // A host that reports a fault never has the step dispatched, even if it calls
    // `after_step` anyway; the work is still pending in the world, so the next good step
    // dispatches it once.
    let mut rig = Rig::attached(Platform::Ios);
    rig.script.clear();
    rig.step(&["ask_feast", "event_level"]).unwrap();
    let dispatched = rig.script.dispatches().len();
    assert_eq!(dispatched, 1);
    rig.ms += 16;
    let mut input = engine_core::InputState::default();
    input.actions.insert("buy_pack".into(), 1.);
    rig.host
        .before_step(rig.engine.world(), &mut input, rig.ms)
        .unwrap();
    rig.engine.step(input).unwrap();
    rig.host.step_failed();
    rig.host.after_step(rig.engine.world(), rig.ms).unwrap();
    assert_eq!(rig.script.dispatches().len(), dispatched);
    rig.tick();
    assert_eq!(rig.script.dispatches().len(), dispatched + 1);
}

#[test]
fn j09_fresh_world_and_gap_floors() {
    let mut first = Rig::attached(Platform::Ios);
    for _ in 0..8 {
        earn_reward(&mut first);
    }
    let instance = first.host.instance();
    // A recovery restart from no save: floor at the journal head, nothing carried over.
    let mut fresh = Rig::with(
        config(Platform::Ios),
        first.saved_journal.clone(),
        engine(false),
    );
    fresh.start();
    let floors: Vec<_> = fresh
        .carried
        .iter()
        .filter_map(|m| match &m.message {
            HostMessage::JournalFloor(f) => Some((f.instance, f.seq)),
            _ => None,
        })
        .collect();
    assert_eq!(floors, [(instance, 8)]);
    assert!(fresh.carried_rewards().is_empty());
    assert_eq!(fresh.view().mark(&instance), Some(8));

    // A gap left by compaction: the journal no longer holds 1 to 6; a world at mark 3
    // would stall on seq 7 without the floor.
    first
        .host
        .committed(&[(
            0,
            &DurableView {
                instance_marks: BTreeMap::from([(instance, 6)]),
                ..DurableView::default()
            },
        )])
        .unwrap();
    first.persist();
    let mut gap = Rig::with(
        config(Platform::Ios),
        first.saved_journal.clone(),
        engine_with_mark(instance, 3),
    );
    gap.start();
    let floors: Vec<_> = gap
        .carried
        .iter()
        .filter_map(|m| match &m.message {
            HostMessage::JournalFloor(f) => Some(f.seq),
            _ => None,
        })
        .collect();
    assert_eq!(floors, [6]);
    assert_eq!(gap.carried_rewards(), [7, 8]);
    gap.step(&["drain"]).unwrap();
    assert_eq!(gap.coins(), 20);
}

#[test]
fn j10_requeue_until_boundary_advances() {
    let mut rig = Rig::attached(Platform::Ios);
    let sample = clock(1_790_000_100_000, 105_000);
    rig.host.host_fact(HostFact::Clock(sample));
    // A step that returns Err before admission: the fact is carried again.
    assert!(rig.step(&["bogus"]).is_err());
    assert_eq!(rig.lane_kinds(), ["clock.sample"]);
    assert!(rig.step(&["bogus"]).is_err());
    assert_eq!(rig.lane_kinds(), ["clock.sample"]);
    rig.tick();
    assert_eq!(rig.lane_kinds(), ["clock.sample"]);
    rig.tick();
    assert!(
        rig.lane_kinds().is_empty(),
        "delivered once the boundary advanced"
    );
    // A request result is held the same way.
    let (id, _) = started_show(&mut rig);
    rig.script.queue(ev::result(
        id,
        Outcome::Failed {
            reason: FailReason::NoFill,
        },
    ));
    assert!(rig.step(&["bogus"]).is_err());
    assert_eq!(rig.lane_kinds(), ["request.result"]);
    rig.tick();
    rig.tick();
    assert_eq!(
        result_of(&rig, id),
        Some(Outcome::Failed {
            reason: FailReason::NoFill
        })
    );
}

#[test]
fn j11_store_dedupe_by_id() {
    let mut rig = Rig::attached(Platform::Ios);
    // One callback per id per session, however many times the store repeats it.
    rig.script
        .queue(ev::purchase("5001", "com.fixture.coin_pack"));
    rig.script
        .queue(ev::purchase("5001", "com.fixture.coin_pack"));
    rig.pump();
    let journal = rig.journal_json().expect("write");
    assert_eq!(journal["entries"].as_array().unwrap().len(), 1);
    rig.host
        .journal_persisted(rig.pending_write.take().unwrap());
    rig.ticks(2);
    rig.step(&["drain"]).unwrap();
    assert_eq!(rig.coins(), 100);
    // A later session: the ledger holds it, so the redelivery creates no entry.
    rig.attach();
    rig.script
        .queue(ev::purchase("5001", "com.fixture.coin_pack"));
    rig.settle();
    assert!(
        rig.journal_json()
            .is_none_or(|j| j["entries"].as_array().unwrap().len() == 1)
    );
    assert_eq!(
        rig.carried
            .iter()
            .filter(|m| m.message.kind() == HostKind::PurchasesTransaction)
            .count(),
        1
    );
    // A revocation of what the ledger holds is `purchases.revoked`, not a grant.
    let mut revoked = ev::transaction("5001", "com.fixture.coin_pack");
    revoked.revoked_utc_ms = Some(1_790_000_500_000);
    rig.attach();
    rig.script
        .queue(ProviderEvent::PurchasesTransaction(revoked));
    rig.settle();
    rig.step(&["drain"]).unwrap();
    assert!(
        rig.carried
            .iter()
            .any(|m| m.message.kind() == HostKind::PurchasesRevoked)
    );
    assert!(rig.fixture().log.contains(&"revoked:5001".to_owned()));
    assert_eq!(
        rig.carried
            .iter()
            .filter(|m| m.message.kind() == HostKind::PurchasesTransaction)
            .count(),
        1
    );
}

#[test]
fn j11_redelivery_after_a_floor_supersedes_and_owned_purchases_report_already_owned() {
    let mut first = Rig::attached(Platform::Ios);
    first
        .script
        .queue(ev::purchase("6001", "com.fixture.coin_pack"));
    first.pump();
    first.persist();
    // A recovery restart from no save: the floor skips the old entry, the store redelivers
    // the unfinished transaction, and the new entry replaces the old one.
    let mut fresh = Rig::with(
        config(Platform::Ios),
        first.saved_journal.clone(),
        engine(false),
    );
    fresh.start();
    assert!(
        fresh
            .carried
            .iter()
            .any(|m| m.message.kind() == HostKind::JournalFloor)
    );
    fresh
        .script
        .queue(ev::purchase("6001", "com.fixture.coin_pack"));
    fresh.pump();
    fresh.persist();
    let journal: serde_json::Value =
        serde_json::from_slice(fresh.saved_journal.as_ref().unwrap()).unwrap();
    let entries = journal["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["seq"], 2);
    fresh.ticks(2);
    fresh.step(&["drain"]).unwrap();
    assert_eq!(fresh.coins(), 100, "granted once into the new world");

    // The store reports `purchased` for an id the ledger already holds: `already_owned`.
    fresh.step(&["buy_pack"]).unwrap();
    let id = fresh.script.dispatches().last().unwrap().id;
    fresh.script.queue(ev::result(
        id,
        Outcome::Purchased {
            transaction_id: "6001".into(),
        },
    ));
    fresh.ticks(3);
    assert_eq!(result_of(&fresh, id), Some(Outcome::AlreadyOwned));
}

#[test]
fn j11_redelivery_answered_in_the_floor_frame_still_supersedes() {
    // EI-408: the attach's unfinished refresh is answered by the first poll, in the same
    // `before_step` that delivers the floor. The old entry is not "above the mark" once
    // the queued floor counts, so the redelivery must replace it (J9, cw15).
    let mut first = Rig::attached(Platform::Ios);
    first
        .script
        .queue(ev::purchase("6101", "com.fixture.coin_pack"));
    first.pump();
    first.persist();
    let mut fresh = Rig::with(
        config(Platform::Ios),
        first.saved_journal.clone(),
        engine(false),
    );
    fresh
        .script
        .queue(ev::purchase("6101", "com.fixture.coin_pack"));
    fresh.start();
    assert!(
        fresh
            .carried
            .iter()
            .any(|m| m.message.kind() == HostKind::JournalFloor)
    );
    fresh.persist();
    let journal: serde_json::Value =
        serde_json::from_slice(fresh.saved_journal.as_ref().unwrap()).unwrap();
    let entries = journal["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0]["seq"], 2,
        "the redelivery replaced the old entry"
    );
    fresh.ticks(2);
    fresh.step(&["drain"]).unwrap();
    assert_eq!(fresh.coins(), 100, "redelivered and granted once");
}

#[test]
fn j04_refinish_when_only_the_ledger_marks_it_finished() {
    // EI-409: the journal is gone, the world's ledger shows the id Finished, and the store
    // still lists it unacknowledged: exactly one finish, once per session.
    let mut old = Rig::attached(Platform::Android);
    old.script.queue(ev::purchase("token-9", "remove_wait"));
    old.pump();
    old.persist();
    old.ticks(2);
    old.step(&["drain"]).unwrap();
    old.commit(0);
    old.script.queue(ev::finished("token-9", FinishStatus::Ok));
    old.ticks(3);
    assert_eq!(
        old.view().transaction_state("token-9"),
        Some(TxState::Finished)
    );
    let Rig { engine, .. } = old;
    let mut rig = Rig::with(config(Platform::Android), None, engine);
    rig.start();
    let before = rig.script.finishes().len();
    rig.script.queue(ev::purchase("token-9", "remove_wait"));
    rig.script.queue(ev::purchase("token-9", "remove_wait"));
    rig.ticks(3);
    assert_eq!(rig.script.finishes().len(), before + 1);
    assert_eq!(
        rig.script.finishes().last().unwrap().store_transaction_id,
        "token-9"
    );
}

#[test]
fn j11_revocation_with_a_full_inbox_is_redelivered_until_applied() {
    // EI-363: `purchases.revoked` with a full inbox changes nothing and records
    // `deferred_capacity`, so the driver keeps redelivering until the ledger shows Revoked.
    let mut rig = Rig::attached(Platform::Ios);
    for i in 1..=62 {
        rig.script
            .queue(ev::purchase(&format!("e{i}"), "com.fixture.coin_pack"));
    }
    rig.script
        .queue(ev::purchase("r1", "com.fixture.remove_wait"));
    rig.pump();
    rig.persist();
    rig.ticks(16);
    assert_eq!(
        rig.view().inbox_free(),
        0,
        "62 grants and a grant with its entitlement"
    );
    let revoked_messages = |rig: &Rig| {
        rig.carried
            .iter()
            .filter(|m| m.message.kind() == HostKind::PurchasesRevoked)
            .count()
    };
    let mut revoked = ev::transaction("e1", "com.fixture.coin_pack");
    revoked.revoked_utc_ms = Some(1_790_000_500_000);
    rig.script
        .queue(ProviderEvent::PurchasesTransaction(revoked));
    rig.ticks(5);
    assert_eq!(rig.view().transaction_state("e1"), Some(TxState::Granted));
    let deferred = revoked_messages(&rig);
    assert!(deferred >= 3, "redelivered while deferred: {deferred}");
    assert!(receipts(&rig).contains(&ReceiptCode::DeferredCapacity));
    // The game drains the inbox: the next delivery applies it, and the redelivery stops.
    rig.step(&["drain"]).unwrap();
    rig.ticks(2);
    assert_eq!(rig.view().transaction_state("e1"), Some(TxState::Revoked));
    let applied = revoked_messages(&rig);
    rig.ticks(4);
    assert_eq!(revoked_messages(&rig), applied);
}

#[test]
fn j12_live_ops_read_before_sdk() {
    let mut rig = Rig::attached(Platform::Ios);
    assert_eq!(
        peek_live_ops(rig.saved_journal.as_deref()),
        Default::default()
    );
    rig.script
        .queue(ProviderEvent::RemoteConfigValues(port::RemoteValues {
            refresh_id: None,
            source: ConfigSource::Network,
            fetched_utc_ms: 1_790_000_000_000,
            values: BTreeMap::from([
                ("engine_min_build".to_owned(), json!(100)),
                ("engine_recommended_build".to_owned(), json!(120)),
                ("engine_service_ads_enabled".to_owned(), json!(false)),
                ("reward_mult".to_owned(), json!(3)),
            ]),
        }));
    rig.pump();
    rig.persist();
    // A new process: the values are known before any SDK would start.
    let journal = rig.saved_journal.clone().unwrap();
    let ops = peek_live_ops(Some(&journal));
    assert_eq!(ops.min_build, Some(100));
    assert_eq!(ops.recommended_build, Some(120));
    assert!(ops.disabled.contains(&Service::Ads));
    assert_eq!(peek_live_ops(Some(b"not a journal")), Default::default());
    let mut next = Rig::with(config(Platform::Ios), Some(journal), engine(false));
    assert_eq!(next.host.live_ops(), &ops);
    next.start();
    // The disabled service is reported unavailable and not enabled for the SDK; the update
    // is required (this build is 42).
    let session = next.carried.iter().find_map(|m| match &m.message {
        HostMessage::Session(info) => Some(info.clone()),
        _ => None,
    });
    let info = session.expect("session");
    assert_eq!(
        info.capabilities[&Service::Ads],
        CapabilityInfo {
            available: false,
            reason: Some(UnsupportedReason::RemoteDisabled)
        }
    );
    assert!(info.capabilities[&Service::Purchases].available);
    let begin = next.script.calls().into_iter().find_map(|c| match c {
        Call::BeginSession(b) => Some(b),
        _ => None,
    });
    assert!(!begin.unwrap().services[&Service::Ads].enabled);
    let update = next.carried.iter().find_map(|m| match &m.message {
        HostMessage::Update(u) => Some(*u),
        _ => None,
    });
    assert_eq!(
        update,
        Some(HostUpdate {
            required: true,
            recommended: true,
            min_build: 100,
            recommended_build: 120
        })
    );
    // A request for the disabled service is never dispatched.
    next.script.clear();
    next.step(&["ask_feast"]).unwrap();
    assert!(next.script.dispatches().is_empty());
    next.ticks(2);
    assert_eq!(
        next.fixture().results.last().map(|(_, o)| o.clone()),
        Some(Outcome::Unsupported {
            reason: UnsupportedReason::RemoteDisabled
        })
    );
}

/// A journal that persisted `engine_min_build = u64::MAX` (before the remote-config bound)
/// still lets a re-attach deliver `host.ready` and the journaled grant (EI-414).
#[test]
fn j12_unsafe_persisted_live_ops_never_block_a_reattach() {
    let mut first = Rig::attached(Platform::Ios);
    earn_reward(&mut first);
    let (id, unit) = started_show(&mut first);
    first.script.queue(ev::reward(id, &unit));
    first.tick();
    let mut journal = first.journal_json().expect("the reward is journaled");
    journal["live_ops"]["min_build"] = json!(u64::MAX);
    let bytes = serde_json::to_vec(&journal).unwrap();

    let engine = std::mem::replace(&mut first.engine, engine(false));
    let mut next = Rig::with(config(Platform::Ios), Some(bytes.clone()), engine);
    next.start();
    assert!(
        next.carried
            .iter()
            .any(|m| m.message.kind() == HostKind::HostReady),
        "host.ready travels"
    );
    assert_eq!(next.carried_rewards(), [2]);
    next.step(&["drain"]).unwrap();
    assert_eq!(next.coins(), 20);
    assert_eq!(next.host.live_ops().min_build, None);
    assert_eq!(peek_live_ops(Some(&bytes)).min_build, None);
    let log = next.host.host_log().join("\n");
    assert!(
        log.contains("dropped the journal's live-ops engine_min_build"),
        "{log}"
    );
    // The repaired values are written back.
    let rewritten = next.saved_journal.clone().expect("a write");
    let rewritten: serde_json::Value = serde_json::from_slice(&rewritten).unwrap();
    assert!(rewritten["live_ops"]["min_build"].is_null(), "{rewritten}");
}

// ------------------------------------------------------------ EI-438: the launch set

fn view_at(instance: uuid::Uuid, mark: u64) -> DurableView {
    DurableView {
        instance_marks: BTreeMap::from([(instance, mark)]),
        ..DurableView::default()
    }
}

/// The entries' seqs of a journal image.
fn seqs_in(journal: &serde_json::Value) -> Vec<u64> {
    journal["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["seq"].as_u64())
        .collect()
}

/// The slot marks of a journal image.
fn marks_in(journal: &serde_json::Value) -> BTreeMap<String, u64> {
    journal["slots"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(slot, mark)| (slot.clone(), mark.as_u64().unwrap()))
        .collect()
}

/// The entries' seqs of the journal image the driver would write now (the last call must
/// have changed the journal).
fn seqs_of(rig: &mut Rig) -> Vec<u64> {
    seqs_in(&rig.journal_json().expect("a journal write"))
}

/// The slot marks of the journal image the driver would write now.
fn slot_marks(rig: &mut Rig) -> BTreeMap<String, u64> {
    marks_in(&rig.journal_json().expect("a journal write"))
}

/// A rig that holds `rewards` persisted rewards and the instance that earned them, and a
/// second rig over that journal with a world at `world_mark`.
fn journal_with_rewards(rewards: u32) -> (Vec<u8>, uuid::Uuid) {
    let mut first = Rig::attached(Platform::Ios);
    for _ in 0..rewards {
        earn_reward(&mut first);
    }
    (
        first.saved_journal.clone().expect("journal"),
        first.host.instance(),
    )
}

/// A purchase the world holds at seq 1 and a reward at seq 2: the world's mark is 2.
fn purchase_and_reward(rig: &mut Rig) -> String {
    rig.script.queue(ev::purchase("token-w", "coin_pack"));
    rig.pump();
    rig.persist();
    rig.ticks(2);
    rig.step(&["drain"]).unwrap();
    earn_reward(rig);
    engine_platform_host::transaction_id("token-w")
}

fn ledger_of(rig: &mut Rig, tx: &str) -> Option<serde_json::Value> {
    let journal = rig.journal_json().expect("a journal write");
    journal["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["body"]["transaction"]["id"] == tx)
        .map(|e| e["ledger"].clone())
}

#[test]
fn j03_one_job_compacts_once() {
    let a = |instance, mark| view_at(instance, mark);
    // A job lists `previous` above and `auto` below the floor: nothing above `auto`'s mark
    // compacts, in either list order.
    for reversed in [false, true] {
        let mut rig = Rig::attached(Platform::Ios);
        for _ in 0..4 {
            earn_reward(&mut rig);
        }
        let instance = rig.host.instance();
        let (previous, auto) = (a(instance, 4), a(instance, 2));
        let job: Vec<(u8, &DurableView)> = if reversed {
            vec![(0, &auto), (1, &previous)]
        } else {
            vec![(1, &previous), (0, &auto)]
        };
        rig.host.committed(&job).unwrap();
        assert_eq!(seqs_of(&mut rig), [3, 4], "reversed={reversed}");
    }
    // One compaction, not one per view: a transaction `Withheld` in the lower-mark view and
    // `Granted` in the higher-mark view, at a seq at or below both marks, is retained with
    // the `Granted` ledger state (the gate is open and the world is above both marks).
    for reversed in [false, true] {
        let mut rig = Rig::attached(Platform::Ios);
        let tx = purchase_and_reward(&mut rig);
        let instance = rig.host.instance();
        let mut low = a(instance, 1);
        low.transactions.insert(tx.clone(), TxState::Withheld);
        let mut high = a(instance, 2);
        high.transactions.insert(tx.clone(), TxState::Granted);
        let job: Vec<(u8, &DurableView)> = if reversed {
            vec![(1, &high), (0, &low)]
        } else {
            vec![(0, &low), (1, &high)]
        };
        rig.host.committed(&job).unwrap();
        let ledger = ledger_of(&mut rig, &tx);
        assert_eq!(
            ledger,
            Some(json!("granted")),
            "retained as granted, reversed={reversed}"
        );
    }
    // A bad or duplicated slot id applies nothing and leaves the journal byte-identical.
    let mut rig = Rig::attached(Platform::Ios);
    for _ in 0..3 {
        earn_reward(&mut rig);
    }
    let instance = rig.host.instance();
    let good = a(instance, 3);
    rig.host
        .committed(&[(0, &good), (1, &a(instance, 2))])
        .unwrap();
    let image = rig.journal_json().expect("image");
    let higher = a(instance, 9);
    assert!(rig.host.committed(&[(2, &higher), (4, &higher)]).is_err());
    assert!(rig.host.committed(&[(2, &higher), (2, &higher)]).is_err());
    assert!(
        rig.host
            .restorable_slots(&[(2, &higher), (4, &higher)])
            .is_err()
    );
    assert!(
        rig.host
            .restorable_slots(&[(2, &higher), (2, &higher)])
            .is_err()
    );
    // An empty job writes the image again: it is the same bytes as before the failures.
    rig.host.committed(&[]).unwrap();
    assert_eq!(rig.journal_json().expect("image again"), image);
}

#[test]
fn j05_restorable_slots_replace_the_set() {
    let mut rig = Rig::attached(Platform::Ios);
    for _ in 0..4 {
        earn_reward(&mut rig);
    }
    let instance = rig.host.instance();
    let v = |mark| view_at(instance, mark);
    // A stale-high mark is lowered, never kept.
    rig.host.committed(&[(0, &v(4))]).unwrap();
    assert_eq!(slot_marks(&mut rig), BTreeMap::from([("0".into(), 4)]));
    rig.host.restorable_slots(&[(0, &v(2))]).unwrap();
    assert_eq!(slot_marks(&mut rig), BTreeMap::from([("0".into(), 2)]));
    // Unlisted slots are retired.
    rig.host.committed(&[(1, &v(3)), (2, &v(4))]).unwrap();
    rig.host.restorable_slots(&[(2, &v(4))]).unwrap();
    assert_eq!(slot_marks(&mut rig), BTreeMap::from([("2".into(), 4)]));
    // A view with no mark for this instance is held at 0.
    rig.host
        .restorable_slots(&[(2, &v(4)), (3, &DurableView::default())])
        .unwrap();
    assert_eq!(
        slot_marks(&mut rig),
        BTreeMap::from([("2".into(), 4), ("3".into(), 0)])
    );
    // One compaction for the call, at the lowest mark.
    earn_reward(&mut rig);
    earn_reward(&mut rig);
    rig.host
        .restorable_slots(&[(0, &v(6)), (1, &v(5))])
        .unwrap();
    assert_eq!(seqs_of(&mut rig), [6]);
    // A repeat call with the same set queues no journal write.
    rig.persist();
    rig.host
        .restorable_slots(&[(0, &v(6)), (1, &v(5))])
        .unwrap();
    assert!(rig.host.take_journal_write().is_none());
    // Views apply in ascending mark: the higher-mark view's ledger state wins, in both
    // list orders.
    for reversed in [false, true] {
        let mut rig = Rig::attached(Platform::Ios);
        let tx = purchase_and_reward(&mut rig);
        let instance = rig.host.instance();
        let mut low = view_at(instance, 1);
        low.transactions.insert(tx.clone(), TxState::Withheld);
        let mut high = view_at(instance, 2);
        high.transactions.insert(tx.clone(), TxState::Granted);
        let set: Vec<(u8, &DurableView)> = if reversed {
            vec![(1, &high), (0, &low)]
        } else {
            vec![(0, &low), (1, &high)]
        };
        rig.host.restorable_slots(&set).unwrap();
        assert_eq!(
            ledger_of(&mut rig, &tx),
            Some(json!("granted")),
            "reversed={reversed}"
        );
    }
    finish_queues_become_finishable();
}

/// Part of `j05_restorable_slots_replace_the_set`: finish queues become finishable.
fn finish_queues_become_finishable() {
    // The queue a reported view lists is finishable only with a session, never in replay.
    let mut first = Rig::attached(Platform::Android);
    first.script.queue(ev::purchase("token-1", "coin_pack"));
    first.pump();
    first.persist();
    first.ticks(2);
    first.step(&["drain"]).unwrap();
    let listed = first.durable();
    assert!(!listed.finish_queue.is_empty());
    let journal = first.saved_journal.clone();

    // Before `attach`: recorded, nothing finished. After `attach`: finished.
    let mut rig = Rig::with(config(Platform::Android), journal.clone(), engine(false));
    rig.host.restorable_slots(&[(0, &listed)]).unwrap();
    assert!(rig.script.finishes().is_empty());
    rig.start();
    assert_eq!(
        rig.script.finishes(),
        [port::Finish {
            store_transaction_id: "token-1".into(),
            consume: true
        }]
    );
    // Repeating the call after `attach` does not finish it a second time while in flight.
    rig.host.restorable_slots(&[(0, &listed)]).unwrap();
    assert_eq!(rig.script.finishes().len(), 1);

    // In replay nothing is finished, before or after `attach`.
    let mut cfg = config(Platform::Android);
    cfg.mode = engine_platform_host::HostMode::Replay;
    let mut replay = Rig::with(cfg, journal, engine(false));
    replay.host.restorable_slots(&[(0, &listed)]).unwrap();
    replay.attach();
    replay.host.restorable_slots(&[(0, &listed)]).unwrap();
    replay.host.committed(&[(1, &listed)]).unwrap();
    assert!(replay.script.finishes().is_empty());
}

#[test]
fn j05_compaction_bounded_by_the_running_world() {
    let (journal, instance) = journal_with_rewards(4);
    // A world restored at mark 1 under slots that hold mark 4.
    let mut rig = Rig::with(
        config(Platform::Ios),
        Some(journal),
        engine_with_mark(instance, 1),
    );
    let v = view_at(instance, 4);
    rig.host.restorable_slots(&[(0, &v), (1, &v)]).unwrap();
    rig.begin();
    assert_eq!(
        seqs_of(&mut rig),
        [2, 3, 4],
        "attach compacts only up to the world's mark"
    );
    let v3 = view_at(instance, 3);
    rig.host.committed(&[(0, &v)]).unwrap();
    assert_eq!(seqs_of(&mut rig), [2, 3, 4], "committed");
    rig.host.slot_retired(1);
    rig.host.committed(&[]).unwrap();
    assert_eq!(seqs_of(&mut rig), [2, 3, 4], "slot_retired");
    rig.host.restorable_slots(&[(0, &v), (2, &v3)]).unwrap();
    assert_eq!(seqs_of(&mut rig), [2, 3, 4], "restorable_slots");
    // Steps re-inject 2 to 4 and raise the world's mark; compaction then proceeds.
    rig.settle();
    assert_eq!(rig.view().mark(&instance), Some(4));
    rig.host.restorable_slots(&[(0, &v)]).unwrap();
    assert!(seqs_of(&mut rig).is_empty());
}

#[test]
fn j05_no_compaction_before_restorable_slots_and_attach() {
    let (journal, instance) = journal_with_rewards(3);
    let v = view_at(instance, 3);
    let rig_at = |journal: &Vec<u8>| {
        Rig::without_launch_set(
            config(Platform::Ios),
            Some(journal.clone()),
            engine_with_mark(instance, 3),
        )
    };
    // `attach` alone compacts nothing, and neither does `committed` or `slot_retired`.
    let mut rig = rig_at(&journal);
    rig.attach();
    rig.host.committed(&[(0, &v)]).unwrap();
    rig.host.slot_retired(2);
    let image = rig.journal_json().expect("image");
    assert_eq!(seqs_in(&image), [1, 2, 3]);
    assert_eq!(marks_in(&image), BTreeMap::from([("0".into(), 3)]));
    // `restorable_slots` after `attach` opens the gate.
    rig.host.restorable_slots(&[(0, &v), (1, &v)]).unwrap();
    assert!(seqs_of(&mut rig).is_empty());
    // `restorable_slots` first, then `committed` compacts nothing until `attach` has run;
    // `attach` then compacts.
    let mut rig = rig_at(&journal);
    rig.host.restorable_slots(&[(0, &v)]).unwrap();
    rig.host.committed(&[(1, &v)]).unwrap();
    assert_eq!(seqs_of(&mut rig), [1, 2, 3]);
    rig.attach();
    assert!(seqs_of(&mut rig).is_empty());
}

#[test]
fn j05_view_of_progress_matches_restored_world() {
    use engine_platform_host::durable_view_of_progress;
    // Two instances, grants and a finish queue.
    let other = uuid::Uuid::from_u128(0x0123_4567);
    let mut rig = Rig::with(config(Platform::Android), None, engine_with_mark(other, 3));
    rig.start();
    earn_reward(&mut rig);
    rig.script.queue(ev::purchase("token-v", "coin_pack"));
    rig.pump();
    rig.persist();
    rig.ticks(2);
    rig.step(&["drain"]).unwrap();
    let mut saves = Vec::new();
    saves.push(rig.engine.capture_progress("view").expect("capture"));
    earn_reward(&mut rig);
    saves.push(rig.engine.capture_progress("view").expect("capture"));
    let first = durable_view_of_progress(&saves[0]).expect("view");
    assert!(first.instance_marks.len() >= 2, "{first:?}");
    assert!(!first.finish_queue.is_empty(), "{first:?}");
    assert!(!first.transactions.is_empty(), "{first:?}");
    for save in &saves {
        let restored = engine_from_progress(save);
        assert_eq!(
            durable_view_of_progress(save),
            Some(engine_platform::durable::durable_view(restored.world()).expect("view"))
        );
    }
    // No section, and a section that fails `validate` (a finish-queue id the ledger lacks).
    let mut bare = saves[0].clone();
    bare.engine.clear();
    assert_eq!(durable_view_of_progress(&bare), None);
    let mut bad = saves[0].clone();
    let envelope = bad
        .engine
        .get_mut(engine_platform::durable::SECTION_NAME)
        .expect("section");
    envelope.data["ledger"]["finish_queue"] = json!(["not-in-the-ledger"]);
    assert_eq!(durable_view_of_progress(&bad), None);
}

#[test]
fn j04_launch_compaction_keeps_a_finished_host_only_ticket_until_the_world_confirms() {
    // The journal was lost, so a redelivered purchase the world holds Granted becomes a
    // host-only ticket. It is finished Ok and persisted, but the process dies before a
    // durable save captures the world as Finished.
    let mut old = Rig::attached(Platform::Android);
    old.script.queue(ev::purchase("token-h", "remove_wait"));
    old.pump();
    old.persist();
    old.ticks(2);
    old.step(&["drain"]).unwrap();
    let Rig { engine, .. } = old;
    let mut first = Rig::with(config(Platform::Android), None, engine);
    first.start();
    first.script.queue(ev::purchase("token-h", "remove_wait"));
    first.pump();
    first.commit(0);
    let save = first.engine.capture_progress("host-only").expect("capture");
    first.pump();
    first
        .script
        .queue(ev::finished("token-h", FinishStatus::Ok));
    first.pump();
    first.persist();
    let journal = first.saved_journal.clone().expect("journal");
    let tickets = |image: &serde_json::Value| {
        image["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["seq"].is_null() && e["finished"] == true)
            .count()
    };
    assert_eq!(
        tickets(&serde_json::from_slice(&journal).unwrap()),
        1,
        "setup: a finished host-only ticket is persisted"
    );
    for slots_first in [false, true] {
        let mut rig = Rig::without_launch_set(
            config(Platform::Android),
            Some(journal.clone()),
            engine_from_progress(&save),
        );
        assert_eq!(
            rig.view().transaction_state("token-h"),
            Some(TxState::Granted)
        );
        let view = rig.durable();
        if slots_first {
            rig.host.restorable_slots(&[(0, &view)]).unwrap();
            rig.begin();
        } else {
            rig.begin();
            rig.host.restorable_slots(&[(0, &view)]).unwrap();
        }
        rig.settle();
        let resent = rig
            .carried
            .iter()
            .filter(|m| m.message.kind() == HostKind::PurchasesFinished)
            .count();
        assert_eq!(resent, 1, "slots_first={slots_first}: one re-send");
        assert_eq!(
            rig.view().transaction_state("token-h"),
            Some(TxState::Finished),
            "slots_first={slots_first}"
        );
    }
}
