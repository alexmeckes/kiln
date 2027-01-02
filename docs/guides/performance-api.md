# Native profiling through project operations

`engine profile` measures monotonic elapsed time around native work for an existing scene or session scenario. It executes the normal application factory and schedule. Spans include preemption and any blocking performed by trusted callbacks; they are not process CPU accounting. It does not measure browser rendering, GPU execution, browser asset admission or perceived responsiveness. Use the browser measurement procedure in [performance.md](../reference/benchmarks.md) for those questions.

The same operation is available through `Project::profile`, MCP `engine_profile`, and HTTP `POST /api/profile`. `engine schema` publishes `profile_schema`; capabilities publish `profile_limits`. All transports use the same request validation and report contract.

## Run a measurement

Build the intended profile explicitly first. Profiling requires that selected native/Wasm publication to be fresh and verified; it never builds, changes the selected profile, or writes build status. A selected dev build is valid, but its timings must not be presented as release timings.

```sh
engine build --project /path/to/game --profile release
engine profile --project /path/to/game --request profile-request.json
```

To profile a saved scenario, pass its project-relative filename. This uses the
same actions, assertions and limits as an inline request.

```sh
engine --compact profile --project examples/action-game --request-json '{"scenario":"tests/mission.scenario.json","runs":2,"warmup_runs":0,"restore_validators":true}'
```

CLI, MCP and HTTP accept the same request. The engine reads the file before
running gameplay. The report records its path and exact-byte SHA-256 in
`identity.scenario_document`. The engine rechecks the file after the measured runs. Different
bytes invalidate the measurement. The resolved request and input digests match those from
embedding the same scenario directly.

An inline request uses the existing scenario format:

```json
{
  "scenario": {
    "path": "scenes/main.scene.json",
    "mode": "scene",
    "ticks": 600,
    "seed": 17,
    "actions": [],
    "assertions": [{ "path": "/tick", "op": "eq", "value": 600 }]
  },
  "runs": 3,
  "warmup_runs": 1,
  "max_samples": 16
}
```

For either scenario mode, set `"validation":{"periodic":300}` to measure the release player policy. The interval must be between 1 and 600. Omitting the field or using `"full"` runs complete validation every step. The unprofiled reference remains Full, so check `validation.exact_snapshot_replay` and `passed` before comparing timings. Warmups and measured runs use the requested policy. Session feedback still rejects Periodic, and `presentation: "per_tick"` remains scene-only.

`validation_policy` counts measured steps only. A source step upgraded to Full during preparation counts once under `reasons.admission`. The profiler samples the source receipt before activation, even if the destination starts a new local clock. This extra pass is in `session.step_total`, outside engine validation phases. A source already checked by the schedule or a platform event retains that reason.

For a campaign, use `mode: "session"`, the world root path, session assertions such as `/session_tick`, and the same logical action tape used by a session scenario. Native profiling performs the same successful-tick preparation and immediate activation as native scenario execution. Asset/GPU admission by a browser host is outside this operation.

The operation pins scene bytes or the complete world bundle once, releases cooperative locks before running game code, and creates fresh runtime state for every execution. Scene-local state, session resources, seed, actions, and transition rules are identical to ordinary scenario execution. Empty omitted input frames are expanded to defaults before computing the input digest.

There is always one unprofiled reference execution. Warmups are uninstrumented and excluded from timing distributions. Measured executions use native monotonic `Instant` readings supplied to the engine's opt-in profiling API. Every warmup and measured final **complete authoritative snapshot and fault** must equal the reference exactly. Timing data never participates in snapshots, checkpoint hashes, or gameplay decisions.

Set `"world_validation_stages": true` when `phase.world_validation` dominates a profile.
The `timings` object reports four stages in execution order.

| Series | Work measured |
| --- | --- |
| `world_validation.invariants` | Lifecycle, jobs, overlaps, swept triggers, relationships and change tracking |
| `world_validation.projection` | Selecting eligible live values and encoding the scene for validation |
| `world_validation.model` | Checking the projected scene against its registered component and scene validators |
| `world_validation.resources` | Running the registered resource validators |

Each full validation contributes a sample for every stage it reaches, including a failing stage.
Partial ticks contribute zero to the parent phase and no samples to these four series.
The parent includes the four stages, clock reads and disposal of temporary validation data.

Set `"restore_validators": true` to break down `phase.restore_validation` in a scene or world session. Look under `timings` for `restore_validator.<name>`. For example, `restore_validator.features.tweens` measures the focused tween plugin’s complete-world check. The full feature bundle groups several invariants in `restore_validator.features.combined`. Each child measures one registered callback. An unlabelled callback uses its zero-based registration index, such as `restore_validator.#3`. In a session the key includes the active scene UUID, so a different scene’s callback at the same index gets its own series. Compare index labels across reports only for the same factory and registration order.

The parent duration includes its children and the cost of reading the clock. Skipped validation contributes no child samples. A failing callback contributes one sample and ends that pass. Reference and warmup runs contribute no timings. To give a game-owned callback a name that survives registration-order changes, use `builder.add_named_restore_validator("game.inventory", validate_inventory)?`.

## Read the result

Transport `ok: true` means a report was produced. Check **`result.passed`** separately. It requires passing scenario assertions, exact reference replay, valid clocks, and unchanged observed source/build identity. A failed gameplay assertion or deterministic runtime fault returns a report with `passed: false`, preserving attempted timing work and the fault. Admission/size/staleness errors use the normal structured error envelope.

The report contains:

- `identity`: selected build/profile/source identity, actual native executable SHA-256, source document/world revisions, catalog digest and application identity, request digest, and normalized input digest. Direct bundled applications without `engine.toml` identify their actual executable and catalog without claiming a project-source identity.
- `validation`: independent assertion, exact replay, monotonic-clock, and source/build stability results.
- `reference` and `runs`: authoritative hashes and bounded assertion/fault evidence. `warmups` retains state hashes and exact-reference comparison results. Full snapshots are compared in memory and omitted from the compact response.
- `timings`: count, total, minimum, median, nearest-rank p95, and maximum in milliseconds for each named series. `tick.total` includes named `phase.*` and `system.*` work. `session.step_total` includes the engine tick, admission, context checking, and candidate preparation. Activation is timed separately. Do not sum overlapping parent and child series.
- `transition_events.prepare` and `transition_events.activation`: `attempted`, `succeeded`, and `failed` counts across measured executions only. Reference runs and warmups are excluded. These are zero for scene mode and session workloads with no transition.
- `outside_tick.initialization` and `outside_tick.observation_and_assertions`: fresh runtime construction/startup, and final snapshot serialization/assertion evaluation. Replay comparison/evidence construction, setup, warmups, the unprofiled reference, final provenance verification, and report aggregation have separate non-tick observations.
- `slow_ticks`: at most the requested number of slowest measured engine ticks, with measured run, input index, scene/local tick, session tick where applicable, and failing phase. This is a bounded diagnostic sample, not a per-tick trace or percentile sample.

Clocks and small profiling vectors add overhead. System/phase timers surround their work; outer totals also include instrumentation and orchestration. Statistics pool samples from the requested measured repetitions of one pinned workload, including all visited scenes. A few repeated runs are not a confidence interval or evidence about other devices, browsers, builds, or workloads. Record external load and machine details separately for performance claims.

### Read transition costs without counting idle steps

| Series                             | Sampling domain                                                                        |
| ---------------------------------- | -------------------------------------------------------------------------------------- |
| `session.transition_prepare`       | Every attempted session step, including zero when no preparation runs.                 |
| `session.activation`               | Every successful session step, including the no-op check when no candidate is pending. |
| `session.transition_prepare_event` | Actual preparation attempts only, including failed destination admission.              |
| `session.activation_event`         | Actual activation attempts only, including failures.                                   |

Use the `*_event` series for transition latency and `transition_events` for outcome counts. An event with zero measured duration still counts; when no such event occurs, its timing series is absent and its counters are zero. Event statistics include failures rather than selecting only successes, and a failed transition still makes `passed` false. Invalid input and system faults before preparation do not count as transition attempts.

The original per-step series remain available for compatibility and total workload attribution. For example, three measured runs of 1,000 steps with two transitions per run produce 3,000 per-step preparation samples but six preparation events. Both series observe the same work: do not add their totals together. These are native preparation/activation costs; browser asset admission and first draw require browser lifecycle observations.

## Bounds and read-only behavior

| Bound                                                            |   Maximum |
| ---------------------------------------------------------------- | --------: |
| Ticks in one execution                                           |    10,000 |
| Measured executions                                              |        10 |
| Uninstrumented warmups                                           |         3 |
| Total requested ticks, including mandatory reference and warmups |    30,000 |
| Retained slow-tick samples                                       |       128 |
| Distinct timing series                                           |       256 |
| Retained timing values for exact statistics                      | 1,000,000 |
| Serialized report                                                |     1 MiB |

The existing scenario action/assertion limits and 8 MiB request limit also apply. Unsupported fields and exceeded limits are errors, not silently truncated work. Fault text is explicitly truncated with original byte count/digest when necessary; small assertion values remain directly visible; larger values are represented by digests and byte counts to keep large state values out of the report.

No authored source or build metadata is changed. Acquiring ordinary scene locks may create coordination directories/lock files. Unlike an ordinary scene operation, profiling rejects a pending durable transaction with `pending_recovery`; use the public transaction operation to recover it first. World snapshots retain the existing ordered cooperative locking rule. Uncontrolled external writers are not isolated; final observations must still match the pinned source before a report can pass.

Game plugins are trusted Rust. They can perform external side effects or block inside a callback; read-only authoring semantics do not sandbox plugin code. Tick/count/byte bounds are not a callback watchdog. Use isolated debugger processes for deadline-supervised experiments with uncertain callbacks.

## Browser observations and interpolation

Both `engineStudio` and `enginePlayer` provide `setProfiling(true)`, `profile()` and
`resetProfile()`. `profile({samples: true})` includes retained frame samples. These
controls observe the existing frame loop; they neither advance nor reset game state.
Bounded profiling is disabled until explicitly enabled. The player's `?measure=1`
option separately exposes legacy initial-frame samples and complete snapshot
observations; it does not enable the runtime profiler. Identity fields describe
the loaded build/runtime; each section declares its own aggregation scope. A host report can span several admitted runtime
owners, while `runtime` describes only the current Wasm owner since construction or
reset. Do not attribute an entire host window to its final scene.

Studio's `identity.source_hash` comes from the running Wasm application. Its
`identity.build_id` is `null`: compiled source identity does not verify the
loaded Wasm bytes, and two publications can share a source hash.
`selected_publication` separately reports the project service's latest selected
build, which can differ while an edit prevents automatic reload. The player
reports the identity declared by its immutable export manifest.
Both include runtime-generation identity; the nested `runtime.identity` also
contains the catalog, source scene revision, current tick and world identity.

The browser report separates frame simulation, host query/update, render submission
and lifecycle spans such as save serialization, storage, restore and first draw.
`load.first_draw_submission` measures runtime candidate admission, including failed
draws; `editor.first_draw_submission` measures authored-preview admission in Studio.
Asynchronous spans measure elapsed wall time and can overlap frames. Quantiles use
bounded retained windows; cumulative totals and maxima cover the full enabled
interval. Runtime timings retain at most 128 named series with 240 samples each.
Invalid clocks and discarded observations are explicit. Resetting or toggling the
profiler invalidates pending asynchronous spans so they cannot enter a new window.

`progress().clock` is a separate host-lifetime ledger. It accounts for admitted
elapsed time, completed fixed ticks, retained accumulator time, clamp/overload loss,
and excluded paused intervals. Resetting the profiler does not reset this ledger.
Pause, asset admission and successful save loading preserve already admitted tick
debt, while excluding their waiting time from new simulation work.

Browser and native desktop play share `engine_runtime::presentation`, which
interpolates previous/current local transforms, recomposes the hierarchy, and
derives matching skin palettes, follow-camera poses and world UI target points. It adds up
to one fixed tick of presentation latency without changing authoritative state.
Pause, restore, scene activation and incompatible hierarchy/skin changes snap to
the current pose. Structural versions and incarnation identities snap affected
ancestor/rig/skin/owner chains while unrelated entities retain their bracket,
including a despawn and replacement under one UUID or an away-and-back parent
change within one tick. The existing network wire epoch remains a conservative
whole-remote-buffer barrier for server topology changes. Plugins should call
`EngineWorld::mark_presentation_discontinuity()` after teleports or respawns. The
hint and interpolation history are transient and excluded from saves/replay.

## Code and verification

The per-series statistics (`count`, `total_ms`, `min_ms`, `median_ms`, `p95_ms`, `max_ms`: the median of an even count is the mean of the two middle values, every percentile nearest-rank) are [`engine_runtime::profile_stats`](../../crates/engine_runtime/src/profile_stats.rs), shared with the device lab's phone-side headless profile (`engine_desktop`'s `lab_tape.rs`, [device lab](../architecture/device-lab.md)), so a device report and a desktop report summarize the same samples with the same rules.

The contract enters at [`Project::profile`](../../crates/engine_cli/src/project.rs), request/aggregation logic lives in [`profile.rs`](../../crates/engine_cli/src/profile.rs), and [`scenario.rs`](../../crates/engine_cli/src/scenario.rs) owns pinned workload loading, normal fault handling, transition activation, and assertions. Core timing wraps the same schedule; there is no second profiling simulation.

```sh
cargo test -p engine_cli --test it --locked -- profiling::
cargo test -p engine_cli --test it --locked -- worlds::
cargo clippy -p engine_cli --all-targets --locked -- -D warnings
```

The focused tests cover CLI/MCP/HTTP discovery and failed assertions, exact scene/session replay, phase attribution, bounds, retained pending decisions, and stale builds rejected without rebuilding or changing selection. Native tests establish this native report contract only; they do not establish browser or GPU performance.
