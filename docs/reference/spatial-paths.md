# Spatial paths and distance followers

`engine.spatial_path@1` is a bounded world-space cubic Bézier path in XY or XYZ.
`SpatialPath::bake()` prepares a reusable `BakedPath`; `sample(distance, mode)`
returns position, a forward unit tangent, effective distance and total length.
This is geometric sampling, independent of navigation, collision or game rules.

## Author and discover

Discover `engine.spatial_path@1`, `engine.path_follower@1`,
`engine.path_follower_state@1` and `engine.path_transform@1` through the selected
application's component catalog. `FeaturesPlugin` installs them; standard guarded
scene operations persist their authored components.

```json
{
  "dimension": "xy",
  "points": [
    { "position": [0, 0, 0], "outgoing": [2, 3, 0] },
    { "position": [6, 0, 0], "incoming": [-2, 3, 0] }
  ],
  "closed": false,
  "samples_per_segment": 32
}
```

Handles are offsets from their point, not absolute control coordinates. Omitted
handles are zero. XY requires zero Z in positions and handles. The path entity's
transform and hierarchy do not move these world-space coordinates. Moving a path
means explicitly editing its geometry and reconsidering its followers.

A path has 2–128 points and 4–128 subdivisions per segment. There are at most
32 paths, 128 followers and 65,536 sampled edges per scene. Source coordinates and
handle offsets must be finite within ±100,000; zero sampled length is rejected.
Closed geometry adds the last-to-first segment. Loop sampling also works on an
open path, but crossing its seam then jumps between endpoints.

## Sampling and caching

Baking samples cubics at uniform parameter intervals and accumulates their
polyline lengths. A distance query uses binary search and interpolation along
that polyline, without allocation or rebuilding. Motion has approximately constant
speed along the original curve; accuracy and tangent smoothness depend on the
chosen subdivision. Tangents are forward segment directions, even when moving
backward. Exact internal knots use the outgoing nonzero edge; a clamped endpoint
uses the final edge. Repeated zero-length edges are skipped.

`PathSampling::Clamp` clamps negative/oversized distances to the endpoints;
`Loop` wraps signed distances. Standalone samplers accept any finite distance.
The runtime keeps bounded source/table caches, rebuilding changed sources and
pruning removed paths. Tables never enter checkpoints. Restore rebuilds them
lazily; it does not use the rebuild to replace saved follower observations.

## Follower intent and controls

On another entity, attach:

```json
{
  "path": "PATH-ENTITY-UUID",
  "speed": 2,
  "start_distance": 0,
  "mode": "clamp",
  "autoplay": true
}
```

Replace the placeholder with an actual UUID. `speed` is signed world units per
second, within ±100,000. Start/seek distance is bounded to ±1e9. Zero speed holds
position; clamp completion stops playback, while loop mode continues. Startup
samples the initial distance; the first gameplay step advances from it. Global
pause and inherited follower inactivity freeze progress. `autoplay` and
`start_distance` apply only at initialization or explicit reset; changing speed
or mode affects subsequent samples.

Public controls are `set_path_playing(world, id, playing)`,
`seek_path_follower(world, id, distance)` and `reset_path_follower(world, id)`.
Run game controls before `features.paths`. Seek changes intent without moving an
entity immediately. Reset explicitly captures the current path incarnation and
geometry and resamples the authored start distance. Failed controls leave the
previous follower state intact.

The state pins both owner and path incarnations plus the geometry hash. A source
edit latches `source_changed` at the next eligible gameplay update; removal,
component removal or UUID recreation latches `source_expired`. Both stop playback
and retain the last sample/progress. Reverting geometry or recreating a UUID does
not restart the action; reset is explicit. Zero-time reconciliation preserves
existing samples. Missing state in a save is rejected rather than silently
restarting progress. Historical samples are structurally validated, not
cryptographically authenticated against an unavailable prior source.

`path` is a declared reference for prefab/layer remapping. The subsystem accepts
expired source history, but high-level entity batches still require their normal
reference repair when deleting referenced entities. Low-level lifecycle changes
are handled through the stopped-source contract.

## Movement authority

The follower itself writes only sampled intent. A physical consumer reads
`PathFollowerState.sample` after `features.paths` and submits movement through its
physics/motor API before the physics step. Collision may prevent it from reaching
the path; game policy decides whether progress waits or continues. This slice
does not install a physics follower, solve obstacles, or infer that policy.

For a nonphysical visual object, add `engine.path_transform@1: {}` alongside a
transform and follower on a **root entity**. The adapter consumes world-space
position on real gameplay steps and preserves rotation/scale. Initial placement
also waits for that first step. It rejects physical bodies and their ancestors,
rig/joint owners, legacy translation animation, and sequence translation writers,
including registered aliases. Authority and intervening source edits are checked
before writes. Competing custom trusted systems must declare and respect the same
ownership; this is not a sandbox for arbitrary Rust callbacks.

The adapter requires its path's control hull and historical sampled position to
fit the transform translation limit of ±100,000. Larger valid intent-only curves
can still be sampled without this adapter. Automatic tangent orientation,
parent-relative translation, banking and physical path-following adapters are
outside this first slice.

## Verification

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_features --locked --lib paths::geometry
CARGO_BUILD_JOBS=2 cargo test -p engine_features --locked --test it -- spatial_paths:: paths_transform::
node scripts/check-spatial-paths.mjs test-results/NEW-SPATIAL-PATHS
```

The engine-only fixture checks XY/XYZ sampling, clamp/reverse/loop/zero speed,
intent-only and explicit translation, local/global/inherited pause, source edits,
source/follower UUID reuse, failed controls and complete saved continuation.
Every recorded state restores through JSON twice; subsequent steps compare
complete uninterrupted/restored snapshots and checkpoints. The verifier compares
entire native-dev and release Node-Wasm results. It uses the shared SDK target,
two Cargo jobs, pinned bindgen and a fresh evidence directory with 12 GiB free;
no new game, private build cache or rendering/device claim.

The [acceptance record](../evidence/spatial-paths-acceptance.json) pins the checked sources,
artifact hashes, test scope and storage cleanup. Existing exact saves require a
compatible catalog/build; these registrations do not migrate older checkpoints.
