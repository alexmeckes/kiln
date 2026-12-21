# Budgeted sight and explicit recent observations

`PerceptionBudgetedPlugin` schedules a bounded number of complete sight samples
while ordinary hearing, memory decay and selection continue every gameplay tick.
It is opt-in after `PerceptionPlugin`; existing factories retain their complete
per-tick sight frames. The [base perception contract](perception.md) still owns
source bounds, next-tick hearing, remembered UUID provenance and completed-physics
occlusion.

```rust,ignore
use engine_features::{FeaturesPlugin, PerceptionPlugin, PerceptionBudgetedPlugin};

builder.add_plugin(FeaturesPlugin)?;
// Install the desired physics plugin before PerceptionPlugin when using occlusion.
builder.add_plugin(PerceptionPlugin)?;
builder.add_plugin(PerceptionBudgetedPlugin { sight_budget: 512 })?;
```

The shared quota is 128–4,096 target-test units per admitted perception boundary.
The immutable `engine.perception_budgeted_sight_config@1` extension describes the
selected quota and policy in catalog identity. Saved mutable scheduling state must
match that configuration; rehashing a save cannot change its configured quota.
A complete selected sensor reserves `max(1, total PerceptionTarget declarations)`
units, including disabled and masked declarations. A sensor has at most 128
possible targets, so the minimum quota always admits one complete sensor.
Reservations conservatively bound candidate tests and therefore physical rays;
actual cone/range/mask failures can make the ray count much smaller. Unused units
that cannot fit another complete sensor wait until the next boundary. There are
still at most 32 sensors, 128 targets, 64 queued sounds and 16 memories per sensor.
With 32 sensors and 128 target declarations, a quota of 512 samples four sensors each
tick and a stable population receives sight every eight gameplay ticks.
A visual event shorter than that interval can be missed entirely. Use a larger
quota or ordinary per-tick sight where every short-lived visual change matters;
queued hearing events retain their independent next-tick delivery.

A saved UUID cursor rotates complete sensor opportunities. New sensors join stable
UUID order; a deleted cursor remains a historical lexical continuation point.
The selected sensor captures its origin, forward direction, eligible target
positions and all blocked-ray observations from the same completed physical
boundary. No unfinished batch mixes observations from different ticks. This is
serial bounded work in the perception producer, rather than a runtime job that
queries live physics from a supposedly pure callback.

Every sensor still resolves a current frame at every admitted perception
boundary. An unsampled sensor receives an empty current sight list, current
hearing, and one tick of memory aging. Its `PerceptionMemory.visible` flags become
false; `perception.visible` therefore never claims an old sight sample is current.
Heard flags retain their existing one-frame meaning. Hearing can update awareness,
position and selection immediately at its original delivery boundary, but never
refreshes the retained sight observation.

## Reading explicitly recent sight

```rust,ignore
let recent = perception_sight_observation(world, sensor_id, 7)?;
if let Some(observation) = recent {
    // Historical visibility within the caller's explicit age bound.
    let saw_something = observation.any_visible;
    let age = observation.age_ticks;
    let sampled_global_tick = observation.sampled_tick;
    let was_sampled_in_current_completed_frame = observation.current_frame_sampled;
}
```

`PerceptionSightObservation` contains the actual dated sight frame, including its
captured origin, direction, target positions and physical blocked bits. Its
`frame.sounds` is always empty. `any_visible` uses the same captured f32
range/cone/blocked predicate as ordinary sight. It never queries current target
positions, physics or target declarations. A remembered target may have been
deleted, disabled, moved or unloaded since the observation.

Age 0 means sight was sampled at the most recent admitted perception boundary;
`max_age_ticks = 0` accepts only that fresh completed sight. Bounds of 0–216,000 are
accepted. A never-sampled or older observation returns `None`. The budget ledger
uses its own saved producer sequence, so global pause, independent time-domain
pumps and dormant world rebasing never age sight. `sampled_tick` remains the
recorded global simulation clock and rebases through the ordinary clock contract.
The reader rejects a sample from the producer's current, not-yet-completed tick.

The reader also works with the default plugin: its complete sight frame has age 0.
The scheduling resource and the optional recent-sight behavior capability are
absent from default factories. `inspect_perception_budget` returns an optional
compact observation of quota, producer sequence, last selected sensor count and
reserved target-test units.

For the typed `perception.visible_recent` condition, explicitly register its
capability before installing the immutable behavior registry and FeaturesPlugin:

```rust,ignore
use engine_features::{BehaviorRegistry, register_perception_budgeted_behaviors};

let mut registry = BehaviorRegistry::builtin();
register_perception_budgeted_behaviors(&mut registry)?;
registry.install(&mut builder)?;
builder.add_plugin(FeaturesPlugin)?;
// Install physics, then PerceptionPlugin and PerceptionBudgetedPlugin as above.
```

Its sole argument is Integer `max_age_ticks` (0–216,000). It calls the same reader and
returns whether any target was actually visible in the accepted historical sight
frame. Explicitly installing the capability also permits its use with default
per-tick perception. The ordinary `visible`, `heard` and `aware` conditions retain
their existing meanings. Game code chooses how much sight latency is acceptable;
the extension adds no pursuit, combat, faction or targeting policy.

## Lifetimes, reconciliation and saves

The scene-scoped budget ledger binds every sensor to its entity incarnation and
exact source hash. It saves the cursor, producer sequence and last actual sight
frame for each sensor. Removing a sensor drops that owned history. Reusing its
UUID clears both owned sight and deliberately copied old current runtime state.
An explicit sensor-source reset removes `PerceptionState` in the same complete edit
and starts empty sight history. Source changes cannot silently repin old sight.

As in the default producer, sensor and target membership uses complete component
queries, including inherited inactive entities. `PerceptionTarget.enabled`, masks
and normal dimensional filters retain their existing authority. The extension
does not silently adopt a different activation policy. Global gameplay pause
freezes production, hearing delivery, memory ages, sight age and fairness.

Zero-time reconciliation maintains membership and explicit resets, but never
samples sight, delivers hearing, advances the producer sequence or changes the
fair cursor. Existing sampled geometry remains historical after a live transform
edit. No-op reconciliation preserves the complete checkpoint.

Restore validates source/incarnation bindings, quota, cursor and bounded sequence
metadata, frame shape and clocks. It replays current memory using the original
recorded frame and verifies that a newly sampled current frame exactly matches
its owned sight history. Unsampled current frames must not contain current sight
or visible memories. Retained physical bits are historical observations; restore
does not query live targets or recompute occlusion. Pending hearing keeps its
existing exact saved delivery clock.

Dormant full-scene archives preserve the ledger, relative sight age and cursor;
registered sight ticks rebase with the world clock. Entity-only travel carries
ordinary perception history under the base contract but does not import another
scene's scheduling ledger. The destination starts without an owned recent sight
sample and admits one through its own fair schedule. No background tasks,
worker tickets or partially sampled physics frames enter saves.

## Verification and limits

```sh
cargo test -p engine_features --test it --locked -- perception:: perception_budgeted::
```

Focused checks cover complete-sensor quotas, fairness, current versus recent
visibility, every-boundary restore, exact next-tick hearing, pause, dormant clock
rebasing, owner/source reset and malformed saved history. Full-budget tests compare
complete default and budgeted perception states. Shared native/Wasm fixtures and
same-process CPU benchmarks supply the separate cross-platform and timing evidence.
The conformance helpers bound each child build to ten minutes. On a heavily loaded
host, prebuild the named native and release-Wasm examples with Cargo, then rerun
the helper with a fresh output directory. A compile timeout is not a passing
conformance result.

Target declarations and lazy world positions are captured once per producer
boundary and reused across selected sensors. This preserves the default complete
frames, f32 predicate, target order and irrelevant-target error behavior. Quotas
bound sight tests and rays, not total engine time: hearing, memory replay,
serialization, validation and physical query traversal also cost CPU time. No GPU,
device timing or universal frame-rate guarantee follows from these limits.

## Measured fixture

The October 21 acceptance used 32 sensors, 128 targets and 256 physical colliders,
with 16 warmup and 96 measured ticks per run. Three trial orders rotated the
preserved pre-change binary, current default and current budgeted modes. Each run
also compared every complete snapshot/checkpoint against a separate profiled pass
and checked final save restoration. The current default's complete state hashes
matched the pre-change binary and initial baseline at all 112 boundaries.

These are CPU milliseconds from a shared development host. Each table entry is
the median of three trial summaries; peak means the median of those trials' worst
ticks, not a guaranteed bound. Raw trial values, source hashes, detection results
and verification receipts are in [the acceptance record](../evidence/perception-budgeted-acceptance.json).

| Fixture | Mode | Median tick | p95 tick | Peak tick | Sight-phase median |
| --- | --- | ---: | ---: | ---: | ---: |
| Dense | Pre-change default | 46.73 | 103.23 | 240.05 | 36.06 |
| Dense | Current default | 52.09 | 66.37 | 100.60 | 35.92 |
| Dense | Budget 512 | 16.07 | 19.39 | 28.00 | 6.18 |
| Sparse | Pre-change default | 15.31 | 22.92 | 34.83 | 5.81 |
| Sparse | Current default | 13.58 | 18.41 | 45.23 | 4.05 |
| Sparse | Budget 512 | 9.04 | 12.67 | 16.23 | 1.47 |

Budget 512 reduced peak target samples from 4,096 to 512. In each dense trial,
all 384 tracked changes were detected with a maximum delay of seven producer
ticks; default sampling had zero producer-tick delay. Prior-frame behavior
consumers add their existing next-tick boundary. There were no missed changes or
overdue observations for the fixture's eight-tick event dwell. The sparse
fixture's only affected sensor aligns with the sampling sweep, so its zero delay
is not a general latency result.

Retained sight increased dense checkpoints from 1,130,605 to 1,192,032 bytes and
sparse checkpoints from 886,032 to 945,797 bytes. The default dense tick median did
not improve; its sight-phase median was effectively unchanged. Target reuse and
boolean early exit therefore do not establish a general default-path speedup.
The measured dense benefit comes from explicitly opting into less frequent sight.
Actual savings depend on candidate geometry, blocker order and the remaining
validation/hearing workload. Host preemption caused large peak variation; these
measurements do not establish a frame-time deadline.

Repeat the current default/budget comparison and physical continuation check:

```sh
CARGO_BUILD_JOBS=2 cargo run --release -p engine_physics2d --example perception_bench --locked -- \
  --mode paired --sight-budget 512 --obstacles 256 --warmup 16 --ticks 96 --trials 3 --profile
node scripts/check-perception-budgeted.mjs test-results/NEW-PERCEPTION-BUDGET-PROOF
```

Acceptance passed 49 focused tests, 16 budgeted XY/XYZ native/Wasm cases and all
three existing generic/XY/XYZ conformance fixtures. Native all-target and Wasm
library Clippy passed for the three affected crates with warnings denied. The
native CLI and shipped release WebGPU/WebGL2 Wasm were rebuilt together. No new
game, renderer changes or device-performance claims are part of this proof.
