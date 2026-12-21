# PS-10 exactly-once and determinism audit

Audit of the effects path on engine main `b78d6071` (Nov 12, 2026): `engine_platform`
(admission, ledger, durable section, wire, state), `engine_platform_host` (driver, journal,
mock `DeviceLife`), the kernel host channels they rely on, and MobileCore's use of the driver
(`engine_desktop` `native/mobile/{services,saves}.rs`). The contract is
[platform services](../architecture/platform-services.md); its accepted limits are not reported as defects.

Every invariant row names its tests on main and one mutation. Each mutation is saved as
`test-results/ps10/mutants/<name>.patch` with the tests expected to fail (`<name>.tests`) and,
for crates outside the two platform crates, the command (`<name>.cmd`). The proof replays every
patch on a clean tree (`ENGINE_PLATFORM_CASES=300`) and reports each listed test as
`failed-as-expected` or `NOT-FAILED`; a `NOT-FAILED` property mutant is re-run at 1,000 cases
before it counts as a finding. The "Failed under the mutant" column is the expectation the
replay checks.

## Invariant map

| Row | Tests on main | Mutation (file: change) | Failed under the mutant | Patch |
| --- | --- | --- | --- | --- |
| I1 | `admission::twice_run_admission_is_identical`; PS-5's `platform_scenarios::resolved_tape_matches_mock_run_native_and_wasm`, mutant `i1-resolved-tape-drops-a-message` (`platform.rs` leaves the first injected message of the first non-empty frame out of the tape), proven on wp/PS-5 93acd3ab; re-run on main after merge. The Wasm half proves consent, clock, lifecycle and analytics traffic on the fixture; Wasm grant parity (rewarded, purchase) is not proven and moves to PS-9 | `engine_platform/src/ledger.rs` `push_inbox`: the inbox serial also adds the parity of the wall clock's nanoseconds (a nondeterminism source on the admission path; admission has no sorted map to reorder, so this is the equivalent one-line break) | `admission::twice_run_admission_is_identical` | `i1-admission-nondeterminism` |
| I2 | engine_core `host_channels::host_messages_never_reach_tick_input` | `engine_core/src/host_channels.rs` `partition_and_dispatch`: a host-channel message is also kept in the tick input | `host_messages_never_reach_tick_input` | `i2-skip-partition` |
| I3 | `requests::outcome_legality_per_kind`; `exactly_once::every_request_terminates_once`; new `engine_platform` `audit::second_result_for_a_done_request_is_an_orphan` | `engine_platform/src/admission.rs` `apply_result`: a record already `Done` takes a second `request.result`. **Finding EI-794:** on main no test failed under this mutant, nor under the same break in `Ctx::resolve` (which `apply_result` shadows): `outcome_legality_per_kind` checks the legality table only, and `every_request_terminates_once` counts the driver's lane. Closed by the new test | `audit::second_result_for_a_done_request_is_an_orphan` | `i3-second-outcome` |
| I4 | `ledger::grants_cross_sessions_results_do_not` | `engine_platform/src/admission.rs` `dispatch`: `ads.reward` and `purchases.transaction` are fenced by session like `request.result` | `ledger::grants_cross_sessions_results_do_not` | `i4-fence-grants` |
| I5 | `ledger::contiguous_prefix_never_overtaken`; `exactly_once::no_double_no_skip_with_rollbacks`; `exactly_once::restorable_slots_bound_compaction` | `ledger.rs` `in_order`: admit `seq + 2` before `seq + 1`. Second patch: `admit_transaction` step 4 skips the transaction-id check. The EI-438 mutants (six, `plan/evidence/wave-z2/EI-438-C.md`) are cited, not redone | `ledger::contiguous_prefix_never_overtaken`; for the transaction-id patch `crash_windows::cw05_store_callback_before_journal_redelivered`, `::cw06_saved_before_finish_already_granted`. `exactly_once::no_double_no_skip_with_rollbacks` does not fail under the transaction-id patch at 300 or 1,000 cases: J11 never re-journals an id the world holds, so the ledger's check is defense in depth the property cannot reach; the `engine_platform` crash-window tests pin it | `i5-seq-plus-two`, `i5-txid-check` |
| I6 | `journal::j03_commit_on_progress_write_only`; `exactly_once::finish_after_commit_under_kills` | `engine_platform_host/src/host/dispatch.rs` `finish_tick`: finish every journaled transaction, not only those a durable save listed (finish on admission) | both | `i6-finish-on-admission` |
| I7 | `driver::replay_mode_never_dispatches` | `dispatch.rs` `after_step`: the Replay gate is dropped, so requests dispatch in Replay mode | `driver::replay_mode_never_dispatches` | `i7-replay-dispatch` |
| I8 | `durable::section_captured_from_same_world`; MobileCore M2 below | `engine_platform/src/durable.rs` `durable_view`: the view reports each mark one grant ahead of the captured section (the view of a later world) | `durable::section_captured_from_same_world` | `i8-view-ahead` |
| I9 | `admission_fuzz::seeded_garbage_yields_receipts_only`; `port_fuzz::port_validate_never_panics` | `admission.rs` `handle`: a boundary with a malformed message returns `Err` instead of a receipt. Second patch: `engine_platform_host/src/port.rs` `display` truncates without the char-boundary check | `admission_fuzz::seeded_garbage_yields_receipts_only`; `port_fuzz::port_validate_never_panics`, `port_fuzz::display_strings_truncate_and_identities_reject` | `i9-receipt-err`, `i9-port-boundary` |
| I10 | engine_core `host_channels::{unregistered_kernel_is_byte_identical, capture_reset_passes_through_with_channel_registered}`; `progress_sections::v1_bytes_unchanged_without_sections` | `host_channels.rs` `include_catalog`: the `host_channels` catalog entry is written with no channel registered | `unregistered_kernel_is_byte_identical` | `i10-empty-catalog` |
| I11 | `budget::maximal_actions_reset_platform_and_ui_validate`; new `audit::lane_platform_caps_are_8_messages_and_16_kib`, `audit::lane_maximal_actions_reset_platform_and_ui_through_before_step`, `mobile_platform_audit::lane_fact_bursts_through_mobilecore_before_step` | `host/budget.rs`: `MAX_PLATFORM_MESSAGES` 8 → 9; second patch `MAX_PLATFORM_BYTES` + 1. **Finding EI-792:** `budget::maximal_…` survives both (it builds `Lane::new(_, 8)` and compares bytes to the constant); the new literal pin test closes it | `audit::lane_platform_caps_are_8_messages_and_16_kib` | `i11-messages`, `i11-bytes` |
| I12 | engine_cli `platform_identity::driver_only_edit_keeps_simulation_identity` | `engine_cli/src/toolchain/identity.rs` domain rule: files under `sdk/crates/engine_platform_host/` are `Domain::Simulation` instead of `Domain::Host`. Reclassifying the crate's package role (`PackageRole::Host` → `Common`, in either the directory or the name-based branch) fails no test: the role only drives dependency promotions, and the synthetic SDK never links the driver from a game crate. That is the known gap EI-492 (open, high); recorded with a note, not re-logged | `driver_only_edit_keeps_simulation_identity` | `i12-sim-domain` |
| I13 | `state_bounds::every_bound_enforced`; `--example validator_budget` (the proof records its median) | `engine_platform/src/state.rs` `validate`: the `requests` bound is dropped | `state_bounds::every_bound_enforced` | `i13-drop-bound` |
| J8 | `validation_forced::request_tick_validates_before_dispatch`, `::effect_and_desired_revision_force_full`; `journal::j08_faulted_step_dispatches_nothing` | `engine_platform/src/lib.rs` `outbound_watermark` returns `[0; 3]` (PX-18's F4 never fires) | the two `validation_forced` tests | `j8-watermark-zero` |
| J1 per show (EI-442) | `journal::j01_second_reward_for_same_show_dropped`; new `audit::reward_repeated_for_one_show_grants_once`; `exactly_once::no_double_no_skip_with_rollbacks` | `engine_platform_host/src/host/events.rs` `on_reward`: the repeated-reward guard (`if show.reward_seq.is_some()`) is disabled | all three; the property test fails through the new per-show oracle | `j1-show-guard` |
| EI-425 fix | new `audit::ei425_superseded_redelivery_gap_is_floored`; new `audit::ei425_gap_floor_never_passes_a_deferred_grant` | `host/mod.rs` `before_step`: the gap floor is disabled; second patch, the first-entry-of-the-step guard is removed | `audit::ei425_superseded_redelivery_gap_is_floored` (the old world never goes quiet) under `ei425-gap-floor`; `audit::ei425_gap_floor_never_passes_a_deferred_grant` (a deferred reward is lost for good) under `ei425-first-in-lane` | `ei425-gap-floor`, `ei425-first-in-lane` |
| MobileCore barrier (MH-07) | `mobile_saves::{one_job_one_commit_call, failed_exact_write_prefers_progress, restore_reports_every_slot_on_every_path}`; new M1–M5 rows | `saves.rs` `Saves::poll`: `!done.settled` dropped. Second patch: the rotated `previous` slot is reported with the current capture's view (breaks J3's copy rule) | `mobile_saves::failed_exact_write_prefers_progress`, `mobile_platform_audit::m1_…`; `mobile_platform_audit::m2_…` | `mc-unsettled-commit`, `mc-previous-view` |

### MobileCore rows (`engine_desktop/tests/mobile_platform_audit.rs`)

Grants reach the world through the journal (no provider): `mobile_device_loss`'s
`PlacementOn` switch adds one rewarded placement to the factory's manifest; launch 1 runs on a
journal of a fixed instance holding one entry, so J9 creates the world's mark (1); reward
entries are then appended above that mark with `Journal::{load, add_grant, take_write}` and the
next launch injects them. "Granted" is a `Grant::AdReward` in the next saved slot's section.
Every relaunch assertion also checks that the exact slot's world holds no `floor_raised`
receipt other than launch 1's, and that the mark moved by exactly the appended count.

| Row | Test | Result |
| --- | --- | --- |
| M1 | `m1_failed_writes_report_as_designed_and_marks_stay_bounded` | Matches MH-07's design: `exact` alone and `host` alone are each reported once; `exact,host` is not reported; the next launch lists both slots every time and restores `progress` after the exact failure. After every job and every launch, the journal's slot marks never exceed the mark each slot's own envelope holds. No finding: single-failure reporting is safe because `committed` carries the view of bytes that are on disk |
| M2 | `m2_rotated_previous_keeps_the_earlier_mark_and_grants_once_from_each_slot` | `previous` keeps the earlier capture's mark (journal slots `{0: 3, 1: 1}`, then `{0: 3, 1: 3}`). Relaunching from exact, `auto` and `previous` each grants the two appended rewards exactly once (mark 3 → 5, four rewards held), with no floor |
| M3 | `m3_progress_after_an_update_grants_once`; `m3_fresh_foreign_and_start_new_floor_at_the_head` | Progress after an update lists `[0]` once and grants the 3 appended rewards once. Fresh, foreign and START_NEW (`restorable_slots(&[])`, `slot_reports` 2) each report an empty set and get J9's head floor; nothing is granted again. Exact, `auto` and `previous` are M2's three relaunches |
| M4 | `m4_recovery_lists_a_slot_whose_section_validates_only` | RECOVERY from game data that fails to prepare (level over its bound) still lists the slot (`[0]`); RECOVERY from an undecodable section does not list it (`[]`). Both match the accepted limits |
| M5 | `m5_autosave_follows_active_time_and_fact_steps_force_full`; `m5_saves_and_policy_never_change_tick_hashes` | Through the ABI the autosave lands after a different tick (0.25 s frames are capped at 4 ticks), with no save under 10 s of ACTIVE time, and the steps carrying the session and its facts report a forced Full (`host_message` or the `engine.platform@1` watermark; `policy` under Full). Cross-run hashes cannot be compared through the ABI because MobileCore's session entropy is random per process (**EI-791**); the engine-level test runs the same factory and tape with a fixed session and MobileCore's save sequence (`validate_full`, `capture_progress`, exact checkpoint) at tick 160, 600 or never, under Full and `Periodic { every: 300 }`: all six runs match at every one of 700 ticks |

## Driver attacks (`engine_platform_host/tests/audit.rs`)

| Attack | Test | Result |
| --- | --- | --- |
| EI-425: a superseded redelivery leaves a mid-journal hole; a world restored below it stalls | `audit::ei425_superseded_redelivery_gap_is_floored` | Reproduced on main: old slot mark 3, journal `[4, 6]` after a fresh world's redelivery replaced seq 5; seq 4 is granted, then seq 6 is `deferred_order` at every step for the rest of the session (every later grant of that timeline is lost). Re-rated **high**. **Fixed here** (15 lines, no wire or state change): `before_step` sends `journal.floor{I, s − 1}` ahead of an entry whose seq `s` skips a seq the journal no longer holds. Persisted entries form a seq prefix, so a seq skipped by the entry that comes first in a step's lane is one the journal no longer retains (a superseded redelivery, or a finished transaction evicted by J5's 256-transaction cap, which a world restored below the eviction never receives). A gap above an entry offered earlier in the same step is left for a later step: that entry can still defer (`deferred_capacity`, because the driver's free count does not see inbox slots used by `purchases.revoked` or entitlement facts ahead of it, or `deferred_capacity` on a full finish queue or ledger) and a floor would raise the mark past it (R1, found at the gate: the reward is lost for good). Guard: `audit::ei425_superseded_redelivery_gap_is_floored` and `audit::ei425_gap_floor_never_passes_a_deferred_grant`, with their mutants `ei425-gap-floor` and `ei425-first-in-lane`. The 10,000 and 100,000-case property runs do not cover R1: the `observe()` oracle cannot see a deferred reward lost to a floor (EI-796); since PS-10b the schedule reaches the gap-floor branch (the `StartNew`/`ContinueOlder` arm, counted by `PlatformHost::gap_floors`, asserted in at least 1% of cases; EI-797). The mock's floor oracle (`retained_seq_in`) is not evidence for R1 (EI-796) |
| J1 per show (EI-442) | `audit::reward_repeated_for_one_show_grants_once` | Twice at once, once after the 2,000 ms hold, once to a new process after a kill: one journal entry, one grant. The property oracle now counts each `(session, request)` a granted reward names once per timeline (`mock/host.rs` `Lineage::reward_shows`, `mock/life.rs` `observe`), so the J1 guard's mutant fails `exactly_once::no_double_no_skip_with_rollbacks`. EI-442's oracle gap is closed on this branch (a note, not a status change) |
| EI-438: `restorable_slots` twice with a lower view | `audit::ei438_restorable_slots_twice_with_a_lower_view_replaces_the_mark` | The set is replaced (`{0: 2}` → `{0: 1}`), never kept high; a later `committed` cannot compact past the lower slot; a world at mark 2 gets seq 3 once |
| EI-438: `slot_retired` before and after `committed` | `audit::ei438_slot_retired_before_and_after_committed` | Retiring an unreported slot changes nothing; retiring the lowest slot compacts to the next one; with no slot left an unreported reward is never compacted |
| EI-438: a launch killed before its first poll | `audit::ei438_kill_before_first_poll_compacts_nothing` | With no `restorable_slots` call even a `committed` compacts nothing, and the next launch re-injects both rewards into a world at mark 0 |
| MobileCore's journal cadence | `audit::cadence_reward_waits_for_the_next_save_job` | The driver offers the journal image in the same `pump` that journaled the reward. With MobileCore's write points (enqueue, `restorable_slots`, `committed`) an ACTIVE reward waits for the next autosave: **10,000 ms** measured from the worst phase. Outside ACTIVE no job is enqueued: after 600,000 ms of OBSCURED pumps the disk image still lacks the reward, and a kill loses it (ad networks do not redeliver). **Finding EI-790 (high), fix package MH-07b**: B5 of the mobile host contract requires the journal write within one `engine_host_poll` |
| Lane (I11), driver half | `audit::lane_maximal_actions_reset_platform_and_ui_through_before_step`, `audit::lane_platform_caps_are_8_messages_and_16_kib` | 128 maximal actions, the capture reset, 40 queued facts and a maximal UI frame: `before_step` adds at most 8 messages and 16 KiB per step, every lane validates, the engine takes every step. MobileCore's half proves fact bursts only (EI-793: no ABI path widens its action map or UI frame). The web composition (WEB-6, parked) is checked by compiling it (`cargo check -p engine_web`) |
| D10 id collision | `audit::d10_hash_form_collision_grants_once` | A store id that is itself `h:` plus 64 hex characters maps to itself and equals a long token's derived id; both name one transaction, granted once. Behaves exactly as D10 states; no supported store emits both forms |
| Clock edges | `audit::clock_edges_never_fault_a_step` | Backwards by 11 minutes, a boot change, `utc_offset_min` ±840 and a sample at 2^53 − 1: every step runs |
| Corrupt journal | `audit::corrupt_journal_starts_a_new_instance` | A new instance with nothing carried (the accepted limit) |
| Kills around the rename, `committed` and `finish`; the J5 rollback below compaction; a backup-restored journal; the 640-entry and 640 KiB bound; the 8-entry LRU; stale, expired and travelled results; the mixed-kind full inbox | `crash_windows::cw01`–`cw19`; `journal::j05_*`, `j06_backlog_soft_and_hard_bounds`, `j09_fresh_world_and_gap_floors`, `j11_*`; `crash_windows::cw12_cloud_adopt_gap_floor`; `ledger::*`, `requests::*`; the `exactly_once` property (mixed-kind boundaries with a full inbox) | Covered by the merged tests named; re-read for this audit, no new case found that they miss. The 8-entry LRU re-admission above the journal floor behaves as the accepted limit states (cw12) |

## Determinism sweep

`git grep -nP '\b(f32|f64|HashMap|HashSet|SystemTime|Instant|thread|rand)\b|std::(time|fs|env)' -- crates/engine_platform/src`
prints 14 lines on this base, all safe (the simulation-side case lives in `crates/engine_platform/tests/audit.rs`):

| Hit | Why it is safe |
| --- | --- |
| `lib.rs:86` | A doc comment (`f64` spelling in the size budget) |
| `manifest.rs:45`, `:46`, `:63` | `ConfigType::Number { min, max }` and the `Number` default: manifest declarations, compared only when a config value is validated; never on an admission or ledger path |
| `manifest.rs:166`, `:167` | `WORST_NUMBER`, a constant for the size bound |
| `manifest.rs:257` | `MAX_INT as f64` for an `Int` bound check: 2^53 − 1 converts exactly |
| `services/analytics.rs:21` | A finiteness and range check on an analytics parameter (validation only) |
| `services/remote_config.rs:143` | The game API reading a config number from the snapshot; a pure read |
| `state.rs:700`, `:701`; `wire.rs:876`, `:888`, `:889` | `thread` is the notification plan's thread field, not `std::thread` |

No `HashMap`, `HashSet`, `std::time`, `std::fs`, `std::env` or random source outside
`RandomStream`; `outbound_watermark` and the validation hooks read only `PlatformState`
serials. `cargo tree -p engine_platform -e normal | grep -c engine_platform_host` prints 0 (D1).
Host code, listed only: `Instant` and `fs` uses in `engine_desktop` `native/mobile/saves.rs`
(37 lines: the save worker, slot I/O, backups, autosave timing) and `services.rs` (2 lines: the
journal read at `Services::new` and its write).

## Findings and issue hygiene

| Issue | Severity | Blocks | State |
| --- | --- | --- | --- |
| EI-425 superseded-redelivery seq gap stalls a restored world | high (re-rated) | MH-11, MH-13 rules | Fixed on this branch; contract note on J9's wording |
| EI-442 property oracle blind to a double reward per show | low | — | Oracle fixed on this branch (note added) |
| EI-790 MobileCore journal cadence: unbounded wait outside ACTIVE, reward lost on a kill | high | MH-07b, MH-09a, MH-11, MH-13 | New; fix package MH-07b (`services.rs` is frozen `src` here). Fixed by MH-07b. |
| EI-791 MobileCore has no deterministic entropy seam | low | MH-09a | New; M5 proven at the engine level instead |
| EI-792 I11 tests compare caps against the constants | low | — | New; closed on this branch by the literal pin test |
| EI-793 MobileCore's lane cannot be widened through the ABI | low | — | New; driver half covers the composition |
| EI-794 no test caught a second outcome for a done request (I3) | low | — | New; closed on this branch by `engine_platform` `audit::second_result_for_a_done_request_is_an_orphan` |

Notes added (statuses are the orchestrator's): EI-637 fixed by `5c391ca9`
(`j04_launch_compaction_…`); EI-662 superseded by MH-07's single `Saves::enqueue`; EI-369 fixed
on main (`durable::save_loads_after_update_drops_config_key_and_experiment`), still open in the
log; EI-411, EI-412 and EI-413 still present on main by reading although PS-4a merged; EI-628
still true (`docs/history/code-map.md` says 17 crash windows; the host has 19). Read and not re-logged:
EI-362, EI-370, EI-398, EI-420, EI-440, EI-492, EI-682, EI-694, EI-700, EI-705, EI-727,
EI-740–EI-743, the EI-661 residual, and the older list (EI-054 is fixed).

**For MH-07b, MH-09a, MH-11 and MH-13:** MH-07b writes the journal synchronously after every `pump` and `after_step` that
changed it (EI-790) before any provider can grant; rebase onto this branch's EI-425 floor,
which can send `journal.floor` from `before_step`; expect `exactly_once` to flag a second grant
for one ad show.

## The 100,000-case run

`ENGINE_PLATFORM_CASES=100000 cargo test -p engine_platform_host --release --locked -j2 --test it -- exactly_once::`
is queued by the proof (step 7); if it has not passed by merge time the orchestrator re-runs it
as an R-PROOF job on main, to pass before H3-engine (Jan 6).
