//! The exactly-once property harness (PS-4b): I3 to I6 against the real driver and a real
//! game factory, under seeded schedules of the things a device does to a process.
//!
//! Each case is `DeviceLife::seeded_schedule(seed, TICKS)` on a device configured by `policy_for(seed)`
//! (seeds `0..cases`, `ENGINE_PLATFORM_CASES`, default 1,000). A case interleaves provider
//! callbacks, steps, durable commits (exact and progress writes separately), process kills
//! at every journal window, rollbacks to the current and previous progress slot, app updates
//! that invalidate the exact slot, store redeliveries, out-of-order callbacks, a full inbox
//! of mixed kinds, seq gaps and journal floors, and ends with a settle and the final checks.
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
    life(policy_for(seed))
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
                    None => !["I3:", "I5:", "I6:"].iter().any(|t| v.starts_with(t)),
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
            "{} of {} cases broke {}; first: seed {seed}: {violations:#?}\nminimal schedule for seed {seed} (policy_for({seed}), {TICKS} ticks): {minimal:#?}",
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
        "ExactSave",
        "RollbackCurrent",
        "RollbackPrevious",
        "AppUpdate",
        "Redeliver",
        "Away",
        "ReorderCallbacks",
        "RetireSlot",
        "Reinstall",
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
    policy
        .remote_config
        .values
        .insert("engine_min_build".to_owned(), serde_json::json!(1e300));
    let mut device = life(policy);
    let schedule = vec![
        press(30, "fetch_config"),
        press(40, "ask_feast"),
        press(120, "drain"),
    ];
    let report = device.run(&schedule, 200).expect("run");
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
/// commit is still a restorable slot, so the restore from it reports the commit and the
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
