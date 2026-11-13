//! The exactly-once property harness (PS-4b): I3 to I6 against the real driver and a real
//! game factory, under seeded schedules of the things a device does to a process.
//!
//! Each case is `DeviceLife::seeded_schedule(seed, TICKS)` on a device configured by `policy_for(seed)`
//! (seeds `0..cases`, `ENGINE_PLATFORM_CASES`, default 1,000); in a quarter of the seeds the
//! game gathers consent at every launch (`life_for`). A case interleaves provider
//! callbacks, steps, durable commits (exact and progress writes separately), process kills
//! at every journal window, rollbacks to the current and previous progress slot, app updates
//! that invalidate the exact slot, store redeliveries, out-of-order callbacks, a full inbox
//! of mixed kinds, seq gaps and journal floors, a start-new arm (a fresh world while an older
//! slot stays held, then the older game continued: the state the EI-425 gap floor exists
//! for, EI-797) and ends with a settle and the final checks.
//! A failure prints its seed and a minimal schedule.
#[path = "support/life.rs"]
mod life;
mod support;
use engine_platform::state::PlatformState;
use engine_platform_host::mock::{
    BuyOutcome, DeviceLife, LifeEvent, LifeReport, Restore, Unsolicited,
};
use life::*;
use std::sync::OnceLock;

const TICKS: u64 = 600;

fn cases() -> u64 {
    std::env::var("ENGINE_PLATFORM_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000)
}

type Schedule = Vec<(u64, LifeEvent)>;

fn run_case(seed: u64, schedule: &Schedule) -> Result<LifeReport, String> {
    life_for(seed)
        .run(schedule, TICKS)
        .map_err(|error| format!("error: {error}"))
}

fn fails(seed: u64, schedule: &Schedule) -> bool {
    match run_case(seed, schedule) {
        Ok(report) => !report.violations.is_empty(),
        Err(_) => true,
    }
}

/// Delta debugging: drop chunks of events while the case still fails.
fn shrink(seed: u64, mut schedule: Schedule) -> Schedule {
    let mut chunk = schedule.len().div_ceil(2).max(1);
    let mut runs = 0;
    loop {
        let mut progressed = false;
        let mut start = 0;
        while start < schedule.len() && runs < 300 {
            let end = (start + chunk).min(schedule.len());
            let mut candidate = schedule.clone();
            candidate.drain(start..end);
            runs += 1;
            if fails(seed, &candidate) {
                schedule = candidate;
                progressed = true;
            } else {
                start = end;
            }
        }
        if chunk == 1 && !progressed || runs >= 300 {
            break;
        }
        if !progressed || chunk > 1 {
            chunk = (chunk / 2).max(1);
        }
    }
    schedule
}

struct Case {
    seed: u64,
    result: Result<LifeReport, String>,
}

/// Every case, run once for the whole file on two worker threads.
fn all_cases() -> &'static [Case] {
    static CASES: OnceLock<Vec<Case>> = OnceLock::new();
    CASES.get_or_init(|| {
        let total = cases();
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(2)) as u64;
        let mut all: Vec<Case> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|worker| {
                    scope.spawn(move || {
                        (0..total)
                            .filter(|seed| seed % workers == worker)
                            .map(|seed| Case {
                                seed,
                                result: run_case(seed, &DeviceLife::seeded_schedule(seed, TICKS)),
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().expect("worker"))
                .collect()
        });
        all.sort_by_key(|case| case.seed);
        all
    })
}

/// Fail with the seed and a minimal schedule when any case broke an invariant tagged `tag`
/// (`None`: any tag that is not I3, I5 or I6, and any harness error).
fn assert_clean(tag: Option<&str>) {
    let mut broken = Vec::new();
    for case in all_cases() {
        let violations: Vec<String> = match &case.result {
            Ok(report) => report
                .violations
                .iter()
                .filter(|v| match tag {
                    Some(tag) => v.starts_with(&format!("{tag}:")),
                    None => !["I3:", "I5:", "I6:", "J5:", "J5-live:"]
                        .iter()
                        .any(|t| v.starts_with(t)),
                })
                .cloned()
                .collect(),
            Err(error) if tag.is_none() => vec![error.clone()],
            Err(_) => Vec::new(),
        };
        if !violations.is_empty() {
            broken.push((case.seed, violations));
        }
    }
    if let Some((seed, violations)) = broken.first() {
        let seeds: Vec<u64> = broken.iter().map(|(seed, _)| *seed).collect();
        eprintln!(
            "seeds that broke {}: {seeds:?}",
            tag.unwrap_or("a harness rule")
        );
        let minimal = shrink(*seed, DeviceLife::seeded_schedule(*seed, TICKS));
        panic!(
            "{} of {} cases broke {}; first: seed {seed}: {violations:#?}\nminimal schedule for seed {seed} (life_for({seed}), {TICKS} ticks): {minimal:#?}",
            broken.len(),
            all_cases().len(),
            tag.unwrap_or("a harness rule"),
        );
    }
}

fn reports() -> impl Iterator<Item = &'static LifeReport> {
    all_cases()
        .iter()
        .filter_map(|case| case.result.as_ref().ok())
}

/// I3: every request ends in exactly one outcome, and a rewarded `closed` never travels
/// before its reward (J7); after the settle no request is left pending.
#[test]
fn every_request_terminates_once() {
    assert_clean(Some("I3"));
}

/// I5: no `(instance, seq)` and no transaction is granted twice in one timeline, a floor
/// never skips a retained grant, and the world catches up with the journal head after
/// rollbacks, updates, fresh starts and cloud-style gaps.
#[test]
fn no_double_no_skip_with_rollbacks() {
    assert_clean(Some("I5"));
    // The schedules did what they claim: every restore path and many grants happened.
    let mut fresh = 0;
    let mut exact = 0;
    let mut progress = 0;
    for report in reports() {
        for restore in &report.restores {
            match restore {
                Restore::Fresh => fresh += 1,
                Restore::Exact => exact += 1,
                Restore::Progress(_) => progress += 1,
            }
        }
    }
    let cases = all_cases().len();
    if cases >= 50 {
        assert!(
            fresh > 0 && exact > 0 && progress > 0,
            "{fresh}/{exact}/{progress}"
        );
        assert!(reports().map(|r| r.rewards_granted).sum::<u32>() > 0);
    }
    // EI-797: the start-new arm builds the state EI-425's gap floor exists for.
    let start_new: u32 = reports().map(|r| r.start_new).sum();
    let continue_older: u32 = reports().map(|r| r.continue_older).sum();
    let gap_floors: u32 = reports().map(|r| r.gap_floors).sum();
    let gap_floor_cases = reports().filter(|r| r.gap_floors > 0).count();
    println!(
        "EI-425 coverage: cases={cases} start_new={start_new} continue_older={continue_older} \
         gap_floor_cases={gap_floor_cases} gap_floors={gap_floors}"
    );
    if cases >= 1_000 {
        assert!(
            gap_floor_cases * 100 >= cases,
            "EI-797: gap floor reached in {gap_floor_cases} of {cases} cases (need >= 1%)"
        );
    }
}

/// EI-797 / EI-425, scripted: an older slot, a rewarded show and a purchase, then a new game
/// (fresh world, slot held; its attach redelivers the unfinished purchase above the floor and
/// leaves a hole), then the older game continued. The driver floors across the hole, the
/// world catches up, and the purchase and the reward are each granted once in the final
/// timeline.
#[test]
fn ei797_start_new_then_continue_older_floors_the_gap() {
    let mut device = life(policy());
    let schedule: Schedule = vec![
        at(40, LifeEvent::ProgressSave),
        press(43, "ask_feast"),
        press(46, "buy_pack"),
        at(100, LifeEvent::StartNew),
        at(102, LifeEvent::Redeliver),
        at(115, LifeEvent::ContinueOlder),
    ];
    let report = device.run(&schedule, 250).expect("run");
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    assert_eq!(report.start_new, 1);
    assert_eq!(report.continue_older, 1);
    assert!(report.gap_floors >= 1, "{}", report.gap_floors);
    let fresh = report
        .restores
        .iter()
        .position(|r| *r == Restore::Fresh)
        .expect("a fresh launch");
    assert!(
        report.restores[fresh..]
            .iter()
            .any(|r| matches!(r, Restore::Progress(_))),
        "{:?}",
        report.restores
    );
    assert_eq!(report.lineage_rewards, 1);
    assert_eq!(report.grants_per_transaction.len(), 1);
    assert_eq!(coins(&device), 100 + 10);
}

/// I6: the store is told to finish a transaction only after a durable progress save listed
/// it, in every kill window; nothing is left unfinished once the device is at rest.
#[test]
fn finish_after_commit_under_kills() {
    assert_clean(Some("I6"));
    if all_cases().len() >= 50 {
        assert!(reports().map(|r| r.finishes.len()).sum::<usize>() > 0);
    }
}

/// The harness's own rules: no step failed unexpectedly, every case settled, the mock built
/// no event the port refuses.
#[test]
fn cases_settle_without_harness_errors() {
    assert_clean(None);
}

/// The same seed gives the same run: the final world, journal, store and every platform
/// message carried hash alike.
#[test]
fn same_seed_same_final_hash() {
    for seed in [0, 1, 7, 11, 23, 41, 64, 99, 172, 255] {
        let schedule = DeviceLife::seeded_schedule(seed, TICKS);
        let first = run_case(seed, &schedule).expect("first run");
        let second = run_case(seed, &schedule).expect("second run");
        assert_eq!(first.final_hash, second.final_hash, "seed {seed}");
        assert_eq!(first.launches, second.launches, "seed {seed}");
        assert!(!first.final_hash.is_empty());
    }
    let other = run_case(3, &DeviceLife::seeded_schedule(3, TICKS)).expect("run");
    let this = run_case(4, &DeviceLife::seeded_schedule(4, TICKS)).expect("run");
    assert_ne!(other.final_hash, this.final_hash, "different seeds differ");
}

/// The schedule mix has every kind of event, drawn from the engine's `RandomStream` alone.
#[test]
fn seeded_schedule_covers_every_event_kind() {
    let mut kinds = std::collections::BTreeSet::new();
    for seed in 0..40 {
        for (_, event) in DeviceLife::seeded_schedule(seed, 3_000) {
            let name = format!("{event:?}");
            kinds.insert(name.split(['(', ' ', '{']).next().unwrap_or("").to_owned());
        }
    }
    for expected in [
        "Press",
        "Kill",
        "KillBeforeJournalPersist",
        "KillAfterPersistBeforeInject",
        "ProgressSave",
        "ProgressSaveKilledBeforeWrite",
        "ProgressSaveKilledBeforeCommit",
        "PairSaveKilledBeforeCommit",
        "RotatePairSave",
        "ExactSave",
        "RollbackCurrent",
        "RollbackPrevious",
        "AppUpdate",
        "Redeliver",
        "Away",
        "ReorderCallbacks",
        "RetireSlot",
        "RetireSlotWhileDown",
        "Reinstall",
        "StartNew",
        "ContinueOlder",
    ] {
        assert!(kinds.contains(expected), "no {expected} in {kinds:?}");
    }
    assert_eq!(
        DeviceLife::seeded_schedule(5, 900),
        DeviceLife::seeded_schedule(5, 900)
    );
    assert_ne!(
        DeviceLife::seeded_schedule(5, 900),
        DeviceLife::seeded_schedule(6, 900)
    );
}

/// A mixed-kind boundary with a full inbox: 80 store transactions and ad rewards arrive
/// while the game drains nothing, the inbox fills to its 64 slots, the rest wait in order,
/// and every grant is admitted once after the drain.
#[test]
fn full_inbox_defers_mixed_kinds_in_order() {
    let mut policy = policy();
    for n in 0..80u64 {
        policy.purchases.deliver_unsolicited.push(Unsolicited {
            at: 10 + n / 8,
            product: "coin_pack".to_owned(),
            quantity: 1,
        });
    }
    policy
        .purchases
        .outcomes
        .insert("remove_wait".to_owned(), BuyOutcome::Purchased);
    let mut device = life(policy);
    let mut schedule: Schedule = Vec::new();
    for t in [5, 13, 60, 110, 160, 210, 260] {
        schedule.push(press(t, "ask_feast"));
    }
    schedule.push(press(120, "buy_remove"));
    device.advance(&schedule, 380).expect("advance");
    let inbox = device
        .engine()
        .and_then(|e| e.world().resource::<PlatformState>())
        .map_or(0, |state| state.inbox.items.len());
    // A purchase needs two free slots (its grant and an entitlement change), so a full inbox
    // holds 63 or 64 items.
    assert!(
        inbox >= 62,
        "the inbox filled while nothing drained it: {inbox}"
    );
    let report = device.run(&[], 0).expect("settle");
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    // Every transaction the store reported was admitted once, in order, after the drain;
    // the asks made while the inbox was full were refused (below 2 free slots).
    assert_eq!(report.grants_per_transaction.len(), 80);
    assert!(report.grants_per_transaction.values().all(|n| *n == 1));
    assert!(report.lineage_rewards >= 1);
    assert_eq!(
        coins(&device),
        80 * 100 + 10 * u64::from(report.lineage_rewards)
    );
}

/// EI-414: a remote-config number outside +-(2^53 - 1), and a live-ops build above it,
/// are dropped at the port with a host log line, and the lane does not stall: `host.ready`
/// arrives, the fetch resolves and a reward is still granted exactly once.
#[test]
fn unsafe_remote_config_does_not_stall_the_lane() {
    let mut policy = policy();
    policy
        .remote_config
        .values
        .insert("reward_mult".to_owned(), serde_json::json!(1e300));
    policy
        .remote_config
        .values
        .insert("boost_cap".to_owned(), serde_json::json!("2e12"));
    // 2^53 + 1: an integer the port carries, a build `host.update` could never.
    policy.remote_config.values.insert(
        "engine_min_build".to_owned(),
        serde_json::json!(9_007_199_254_740_993_u64),
    );
    let mut device = life(policy);
    let schedule = vec![
        press(30, "fetch_config"),
        press(40, "ask_feast"),
        press(120, "drain"),
    ];
    let report = device.run(&schedule, 250).expect("run");
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    assert_eq!(coins(&device), 10, "the reward was granted once");
    let world = device.engine().expect("process").world();
    assert!(
        engine_platform::api::session_ready(world),
        "host.ready arrived"
    );
    let log = device.host().expect("process").host().host_log().join("\n");
    assert!(log.contains("dropped remote config reward_mult"), "{log}");
    assert!(
        log.contains("dropped remote config engine_min_build: above 2^53 - 1"),
        "{log}"
    );
    assert!(
        fixture(&device).results.iter().any(|(_, outcome)| matches!(
            outcome,
            engine_platform::wire::Outcome::Completed {
                changed: Some(true),
                ..
            }
        )),
        "the fetch resolved: {:?}",
        fixture(&device).results
    );
}

/// Regression (EI-435, seed 2796 of the 10,000-case run): a progress write killed before its
/// commit is still a restorable slot, so the launch set reports it (EI-438) and the
/// journal keeps every grant above its mark. A later save, then the loss of that newer save
/// (rollback to the previous slot), finds the reward granted between them again.
#[test]
fn rollback_to_a_slot_whose_commit_was_lost_keeps_later_grants() {
    let schedule: Schedule = vec![
        press(203, "buy_remove"),
        at(229, LifeEvent::ProgressSaveKilledBeforeCommit),
        press(234, "ask_feast"),
        at(259, LifeEvent::ProgressSave),
        at(351, LifeEvent::RollbackPrevious),
    ];
    let report = run_case(2796, &schedule).expect("run");
    assert!(report.violations.is_empty(), "{:#?}", report.violations);
    assert!(report.restores.contains(&Restore::Progress(0)));
}

/// EI-438, J5(c): a progress write and an exact write of one job land and the process dies
/// before `committed`. The launch takes the exact path, yet `restorable_slots` lists the
/// progress slot from its own envelope, so the grants earned afterwards survive an update
/// and a fallback to that slot.
#[test]
fn unreported_slot_behind_an_exact_save_keeps_later_grants() {
    let schedule: Schedule = vec![
        press(10, "ask_feast"),
        press(30, "drain"),
        at(40, LifeEvent::PairSaveKilledBeforeCommit),
        press(60, "ask_feast"),
        press(80, "ask_feast"),
        press(100, "drain"),
        at(110, LifeEvent::ProgressSave),
        at(130, LifeEvent::AppUpdate { to_build: 1 }),
        at(150, LifeEvent::RollbackPrevious),
    ];
    let report = run_case(1, &schedule).expect("run");
    assert!(report.violations.is_empty(), "{:#?}", report.violations);
    assert!(
        report.restores.contains(&Restore::Exact),
        "{:?}",
        report.restores
    );
    assert!(report.j5_added > 0, "the launch set listed an unknown slot");
}

/// EI-438, J5 live-world bound: a rotation job after a rollback reports a copied slot and the
/// capture in one call, before the world has re-injected the journal's later rewards; the
/// restore of the rotated `auto` afterwards still finds every one.
#[test]
fn rotated_copy_above_a_restored_world_keeps_grants() {
    let schedule: Schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "ask_feast"),
        at(20, LifeEvent::ProgressSave),
        press(30, "ask_feast"),
        at(40, LifeEvent::ProgressSave),
        press(50, "ask_feast"),
        at(60, LifeEvent::ProgressSave),
        press(70, "ask_feast"),
        at(80, LifeEvent::ProgressSave),
        press(90, "drain"),
        at(100, LifeEvent::RollbackPrevious),
        at(100, LifeEvent::RotatePairSave),
        press(110, "drain"),
        at(140, LifeEvent::Kill),
        press(160, "drain"),
    ];
    let report = run_case(1, &schedule).expect("run");
    assert!(report.violations.is_empty(), "{:#?}", report.violations);
    assert!(report.j5_rotate > 0, "the rotation reported a copy");
}

/// EI-438: the J5 oracles over every case. `J5` (safety): no reward above the lowest bound
/// of the running world, each held slot and the exact slot is ever compacted. `J5-live`
/// (liveness): no committed reward at or below the lowest driver-visible bound is kept.
/// Prints how many cases armed each way the oracle can matter.
#[test]
fn restorable_slots_bound_compaction() {
    assert_clean(Some("J5"));
    assert_clean(Some("J5-live"));
    let count = |arm: fn(&LifeReport) -> u32| reports().filter(|r| arm(r) > 0).count();
    let drew = |kind: &str| {
        all_cases()
            .iter()
            .filter(|case| {
                DeviceLife::seeded_schedule(case.seed, TICKS)
                    .iter()
                    .any(|(_, event)| format!("{event:?}").starts_with(kind))
            })
            .count()
    };
    let added = count(|r| r.j5_added);
    eprintln!(
        "EI-438 coverage: cases={} added={added} lowered={} rotate_copy={} world_below={} pair_kill={} rotate={} retire_down={}",
        all_cases().len(),
        count(|r| r.j5_lowered),
        count(|r| r.j5_rotate),
        count(|r| r.j5_world_below),
        drew("PairSaveKilledBeforeCommit"),
        drew("RotatePairSave"),
        drew("RetireSlotWhileDown"),
    );
    if cases() >= 1_000 {
        assert!(added > 0, "no case armed the launch-set oracle");
    }
}

/// EI-436: a game that gathers consent at launch. The driver's own gather carries an id from
/// `INTERNAL_REQUEST_BASE`, above any port integer, so the mock answers it with its consent
/// section alone (`error` set when the form fails) and never with a `request.result` the
/// port refuses. For every outcome the gather ends at once, `host.ready` arrives well before
/// the 10 s consent timeout, and the run across a kill and a relaunch stays clean.
#[test]
fn launch_gather_is_answered_by_the_consent_section() {
    use engine_platform_host::mock::ConsentOutcome;
    for outcome in [
        ConsentOutcome::Obtained,
        ConsentOutcome::Denied,
        ConsentOutcome::NotRequired,
        ConsentOutcome::Error,
    ] {
        let mut policy = policy();
        policy.consent.regime = engine_platform::wire::Regime::Gdpr;
        policy.consent.outcome = outcome;
        policy.consent.purposes = vec![1, 3, 4, 7, 9, 10];
        policy.consent.google_vendor = true;
        let mut device = life_gathering(policy);
        device.advance(&[], 30).expect("advance");
        let world = device.engine().expect("process").world();
        assert!(
            engine_platform::api::session_ready(world),
            "{outcome:?}: host.ready within 0.5 s of attach"
        );
        let schedule = vec![
            press(40, "ask_feast"),
            at(120, LifeEvent::Kill),
            press(160, "ask_feast"),
            press(260, "drain"),
        ];
        let report = device.run(&schedule, 300).expect("run");
        assert!(
            report.violations.is_empty(),
            "{outcome:?}: {:#?}",
            report.violations
        );
        assert!(
            device
                .host()
                .expect("process")
                .handle()
                .rejected()
                .is_empty(),
            "{outcome:?}"
        );
        assert_eq!(report.launches, 2, "{outcome:?}");
    }
}

/// EI-437: the provider polls at the frame's own tick. A scripted event lands in the frame of
/// the tick it names, and an event scheduled for the tick a kill happens at is delivered once,
/// by the new process, not also by the one that died the frame before.
#[test]
fn scripted_events_land_on_their_tick_once_across_a_kill() {
    use engine_platform_host::mock::{RawEvent, ScriptedEvent};
    let mut policy = policy();
    for at in [50, 120] {
        policy.script.push(ScriptedEvent {
            at,
            event: RawEvent {
                kind: "notifications.opened".to_owned(),
                data: serde_json::json!({"key": "daily"}),
            },
        });
    }
    let mut device = life(policy).with_trace();
    let report = device.run(&[at(120, LifeEvent::Kill)], 200).expect("run");
    assert!(report.violations.is_empty(), "{:#?}", report.violations);
    let opened: Vec<(u64, u64)> = device
        .trace()
        .iter()
        .filter(|carried| {
            matches!(
                carried.message.message,
                engine_platform::wire::HostMessage::NotificationsOpened(_)
            )
        })
        .map(|carried| (carried.tick, carried.launch))
        .collect();
    assert_eq!(opened, vec![(50, 1), (120, 2)]);
}

/// EI-441: an ask-to-buy purchase is no store transaction until it is approved. A kill before
/// the approval (and so the next attach's `refresh{unfinished}`), a `Redeliver` and a
/// `purchases.restore` report nothing early; the approval grants exactly once.
#[test]
fn ask_to_buy_grants_only_at_its_approval_across_a_kill() {
    let mut policy = policy();
    policy
        .purchases
        .outcomes
        .insert("coin_pack".to_owned(), BuyOutcome::Pending);
    let mut device = life(policy);
    let schedule = vec![
        at(3, LifeEvent::ProgressSave),
        press(10, "buy_pack"),
        at(60, LifeEvent::Kill),
        at(80, LifeEvent::Redeliver),
        press(90, "restore"),
        press(120, "drain"),
        at(130, LifeEvent::ProgressSave),
    ];
    device.advance(&schedule, 150).expect("advance");
    let approvals = device.store().approvals();
    assert_eq!(approvals.len(), 1, "the approval survived the kill");
    let approve_at = approvals[0].approve_at;
    assert!(
        approve_at > 300,
        "approved 300 ticks after the pending result"
    );
    // Up to the frame before the approval tick: no transaction, no grant.
    device
        .advance(&[], approve_at - device.tick())
        .expect("up to the approval");
    assert_eq!(device.tick(), approve_at);
    assert!(device.store().unfinished().is_empty());
    assert!(device.store().finished().is_empty());
    assert!(state(&device).ledger.transactions.is_empty());
    let early = device.report();
    assert!(early.grants_per_transaction.is_empty(), "{early:?}");
    assert!(early.violations.is_empty(), "{:#?}", early.violations);
    assert_eq!(coins(&device), 0);
    // The approval tick's poll creates the transaction; the settle grants and finishes it.
    let report = device.run(&[], 1).expect("settle");
    assert!(report.violations.is_empty(), "{:#?}", report.violations);
    assert_eq!(
        report.grants_per_transaction,
        [("mock-tx-1".to_owned(), 1)].into_iter().collect()
    );
    assert_eq!(report.finishes, ["mock-tx-1"]);
    assert!(device.store().approvals().is_empty());
    assert_eq!(coins(&device), 100);
}

/// EI-439: an away jump that would take the mock's clock past half the port's integer range
/// is refused before anything happens, by `MockHost::away` and so by `LifeEvent::Away`.
#[test]
fn an_away_jump_past_the_clock_range_is_refused() {
    use engine_platform::wire::MAX_INT;
    use engine_platform_host::bindings::{Bindings, Channel};
    use engine_platform_host::mock::{MAX_CLOCK_MS, MockError, MockHost};
    let engine = support::engine(false);
    let mut host = MockHost::new(policy(), Bindings::default(), Channel::Lab).expect("host");
    host.attach(&engine, support::launch()).expect("attach");
    host.away(&engine, MAX_INT / 4, None).expect("in range");
    let utc_ms = host.utc_ms(host.tick());
    let away_ms = host.device().away_ms;
    for jump in [MAX_INT / 4, u64::MAX] {
        assert!(
            matches!(host.away(&engine, jump, None), Err(MockError::Clock(_))),
            "{jump}"
        );
        assert_eq!(host.device().away_ms, away_ms, "{jump}");
        assert_eq!(host.utc_ms(host.tick()), utc_ms, "{jump}");
    }
    assert!(utc_ms <= MAX_CLOCK_MS);

    let mut device = life(policy());
    device.advance(&[], 5).expect("advance");
    let error = device
        .advance(&[at(5, LifeEvent::Away { ms: u64::MAX })], 1)
        .expect_err("refused");
    assert!(matches!(error, MockError::Clock(_)), "{error}");
}
