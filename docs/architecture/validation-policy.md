# Release validation policy

Adopted Nov 9 2026 (PX-18, developer approval). Implemented by PX-18b in `crates/engine_core/src/validation_policy.rs` and `crates/engine_core/src/tick_dirty.rs`. This is the engine copy of the decision record's sections 2 and 4; [device lab](device-lab.md#decision-rules) holds the frozen rule.

## Why

`Engine::step` used to end every step, paused or not, with complete-world validation (`EngineWorld::validate`: lifecycle, jobs, spatial overlaps, swept triggers, relationships, change tracking, then a scene projection that encodes every component of every entity, checks wire numbers and runs the model and scene validators, then every resource validator), every restore validator and the presentation build. On the game's slice (349 entities) validation and restore validation were about 88% of the dev-profile tick (p95 about 10 ms on a desktop M4 Pro). Release builds now run that complete pass only at forced points and check the values written by each step in between.

## Policy and who sets it

- `engine_core::ValidationPolicy { Full, Periodic { every } }`, `every` in 1..=600. **`Full` is the default of every `Engine`.**
- `ValidationPolicy::for_build()` is `Full` under `debug_assertions` and `Periodic { every: 300 }` otherwise (5 s of simulation).
- Only a host sets the policy, with `Engine::set_validation_policy` (or `PlayerRuntime::set_validation_policy`). Both shipping native player hosts do: MobileCore at prepare (after `saves.restore` on the runtime it keeps) and the native desktop player (`engine_desktop`, after `PlayerRuntime::from_package` and carried across save loads), each with `ValidationPolicy::for_build()` (`Full` in debug/dev builds, `Periodic { every: 300 }` in release builds). Development-only override: with `EH_FLAG_DEV_DIAGNOSTICS` set, `ENGINE_VALIDATION_POLICY=full|periodic:N` from the environment wins; with the flag clear it is ignored. No ABI or `EhConfig` change. The development report (`mobile-report.json`) carries `validation_receipt`.
- **The policy travels with the engine.** `restored_candidate` (and so `restore`, `Simulation::saved_candidate`, `edited_candidate` and `player_paused_candidate`, which every pause toggle swaps in, also mid-step) copies the source's policy and watermarks; `replace_resources` keeps them. Each of these validates fully, so only the schedule state (last Full tick, step-call counter) restarts; the receipt's step counts are cumulative.
- **Always `Full`:** Studio, `engine test`, scenarios, replays, `engine_web`, debug/dev builds of desktop and mobile players, every test, parity and conformance check, and `engine feedback`, `engine profile` and the lab's headless profile unless their request carries an explicit `validation` field (feedback: scene scenarios only, with a complete-world check before each result; a scenario, replay or parity check run through such a request follows it; see [native feedback](../guides/native-feedback.md#faster-long-replays-periodic-validation)).
- The policy is host configuration. It is not catalog identity and not checkpointed: it never enters `identities.simulation`, `catalog_hash`, `state_hash`, a snapshot, a checkpoint or a save, and switching it never refuses a save. Validation watermarks are likewise **not** catalog identity.

## Which steps run Full

A step runs complete-world validation (unchanged `EngineWorld::validate` plus every restore validator) when any of these holds. The checks run inside that step, before it returns `Ok`.

| # | Point | Rule |
| --- | --- | --- |
| F1 | Policy `Full` | every step |
| F2 | Schedule | (a) an admitted step whose tick after the increment is a multiple of `every`, using the absolute tick so a restored session keeps its schedule; or (b) any step call, admitted or paused, once `every - 1` step calls passed without a Full step. Both are functions of the tape, never of wall time |
| F3 | Platform-message steps | the step's input carries a message on a registered host channel (checked before the partition consumes it) |
| F4 | Outbound-platform steps | a registered validation watermark differs from its value at the end of the previous step. `engine_platform` registers `engine.platform@1`: `[requests.serial, effects.serial, desired.revision]` |
| F5 | Admission | world sessions run Full only; a host that sets a policy on a world session must first add a forced admission step |
| F6 | Startup, restore, candidates | `EngineBuilder::build`, `restored_candidate`, `edited_candidate`, `replace_resources`, `restore` and `player_paused_candidate` validate fully, unchanged |
| F7 | Save and checkpoint | `checkpoint` and `capture_progress` validate fully on every call. `Engine::validate_full(&mut self)` validates now and, on failure, faults the session like a faulting step; `PlayerRuntime::validate_full` wraps it and `Saves::on_exit_active` calls it before `write_slot`, so a save is never written from, and never silently skipped over, an invalid world |
| F8 | Debug and dev builds | `for_build()` is Full |

`EngineBuilder::register_validation_watermark(name, fn(&EngineWorld) -> [u64; 3])`: at most 4 per engine, unique names; the read must be O(1) and must not serialize.

J8 holds without a driver change: every step that creates something dispatchable runs Full (F4), and every step carrying inbound platform facts runs Full (F3). Entries created at a Full step may be dispatched after any later `Ok` step.

## Every other step: component-local checks

On a step that is not Full, after the systems and before the tick increment (profile phase `component_validation`):

1. Unchanged on every step: input admission, each system's processing check, the host-channel partition and anything a system checks itself.
2. For each (entity, registered component) whose value changed since the previous step boundary: exactly Full's per-value path, `encode`, `validate_wire_numbers`, `ComponentRegistry::validate_component`, with no decode and no hand-written check. For each registered resource mutably borrowed or replaced during the step: its registered validator. Each of these is a check Full runs on the same value, so **a Periodic fault at step k implies a Full fault at step k**.
3. Not run until the next Full point (at most `every - 1` step calls away, and before anything leaves the engine): lifecycle, jobs, spatial overlaps, swept triggers, relationships, change-tracking checks, cross-entity references, `requires`, scene and runtime-projection validators, untouched resources and every restore validator.

A corrupt value (NaN, infinity, out of range, rejected by its component validator) therefore faults **at the tick it was written** under both policies; a persisting cross-entity or whole-world violation faults at the next Full point.

**Limit: transient violations.** A cross-entity or whole-world violation written at tick k and repaired before the next Full point faults under Full and never under Periodic. Such a state never reaches a save, checkpoint, progress capture, platform dispatch or admission (all Full). It is a masked game bug; the shadow replay (below) looks for these.

This is not the incremental dirty-set validation that [device lab](device-lab.md#decision-rules) keeps out of scope and that regressed in October ([performance](../reference/benchmarks.md)): Full is unchanged and remains the only authority; component-local checks are an early tripwire whose cost scales with what changed.

Profiling: under `Periodic`, a skipped phase records 0 ms (`world_validation` and `restore_validation` on partial steps, `component_validation` on Full steps), so each phase series keeps one sample per step; under `Full` the phases are exactly as before. `TickProfile` keeps its shape.

## The dirty set (`tick_dirty`)

- Component values: bevy_ecs change ticks. Every mutable path goes through `Mut<T>` (`EngineWorld::get_mut`, typed `Write<T>` queries, which mark every row they visit) or a bevy insert (insert, spawn, pools, batch staging), including writes that store an equal value. Nothing else in the engine advanced the change tick, so the step boundary calls `World::increment_change_tick` itself, as does every newly created world.
- A step during which the ECS world was replaced (entity-batch commit, a pause toggle, a restore or candidate) treats every entity and resource as dirty. Narrowing a batch commit to its ids is a measured follow-up.
- Structural changes (spawn, despawn, insert, remove, reparent) are recorded through the presentation structure marks, including despawned ids.
- Resources: a per-step touched set filled by `EngineWorld::resource_mut` (so `SystemWorld::resource_mut`), the change journal's own borrow and every internal resource replacement.
- `pub(crate)` accessors for CONT-5: `changed_components()`, `changed_entities()`, `structural_changes()` and `touched_resources()` on `EngineWorld`, cleared at each step boundary (after presentation).
- The set is independent of `ChangeTrackingPlugin` and never enters state, a checkpoint or a hash. Full steps call `check_change_ticks`, so bevy's tick wrap can never hide a change.

## Receipts

`Engine::validation_receipt()` returns `ValidationReceipt { policy, last_full_tick, full_steps, partial_steps, skipped_since_full, last_reason }`, with `ForcedValidation { Policy, Schedule, HostMessage, Watermark(name), Admission, Startup, Restore, Explicit }`. `skipped_since_full` never exceeds `every - 1` on any step call. `validate_full` sets `last_reason: Explicit` and `last_full_tick` but leaves the step-call counter, so the schedule stays a function of the step sequence and never of host save timing.

`engine profile` takes `"validation": "full"` (default, omitted from the request digest) or `{"periodic": N}`; warmup and measured runs use the requested policy while the unprofiled reference run stays Full, so `exact_snapshot_replay` also compares the policy against Full. The report adds `validation_policy` (policy, Full and partial step counts, `full_step_share`, reasons, component-local counts and world-swap step cost). `snapshot()` does not validate: it reads the world the last step left.

## Determinism and native/Wasm parity

1. **State.** Validation and restore validators read the world and write nothing that is state; their only side effects are exact derived caches outside every hash. For any tape on which Full never faults, the policy run produces the same state at every tick on every platform (`validation_policy_fixtures::bundled_scenes_same_hashes_full_and_periodic`).
2. **Faults.** On a world that becomes invalid at step k and stays invalid, Full faults at k; the policy faults in `[k, next Full point]`, at most `every - 1` step calls later and never after a save, checkpoint, platform dispatch or admission. The schedule and every forced reason are functions of the tape and the world, so native and Wasm fault at the same step under the same policy. Fault messages may differ between a component-local and a Full detection and are not compared.
3. **Identities.** No change to `catalog_hash`, `identities.simulation`, the checkpoint format, the snapshot shape, save bytes, the C ABI or the stage table.
4. **Shadow replay.** Replaying valid synthetic scenarios under both policies proves only purity. The shadow replay replays **tapes recorded from Periodic runs** under Full, which is what finds a masked transient fault: PX-18b's proof runs the four mobile embed tapes under `ENGINE_VALIDATION_POLICY=periodic:7` and replays each recording in Wasm (`engine_web` is always Full); `scripts/check-validation-shadow.py --engine BIN --project DIR --every 7,300 --output NEW_DIR` takes `--scenario FILE`, `--scene S --ticks T [--seed S] [--tape FILE]` or `--lab-report DIR --scene S` (a pulled lab trace run and its tape) and runs one `engine profile` request per input and N (reference Full, measured run `periodic:N`). It exits 1 when Full faults and the policy does not (a masked fault, with the step), when the policy faults outside `[full_step, full_step + N - 1]` or with no Full fault, or when `state_hash` or `snapshot_digest` differ with no fault or on the prefix before the first fault; fault messages are not compared. Exit 2 is bad arguments. `--self-test --engine BIN` checks the comparator on canned results and the invalid fixture (a cross-entity violation written and repaired between two Full points) through the real engine. Until CI runs (U-41) both are steps of the local proofs.

Tests: `crates/engine_core/src/validation_policy_tests.rs` (run with `cargo test -p engine_core --lib -- validation_policy_tests`), `crates/engine_platform/tests/validation_forced.rs` and `crates/engine_cli/tests/validation_policy_fixtures.rs`. Measured results: `docs/validation-policy-acceptance.json` (committed from the PX-18b proof).
