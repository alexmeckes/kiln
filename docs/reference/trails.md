# Trails and ribbons

`engine.trail_emitter@1` records a bounded fixed-tick history of a moving point.
`engine.trail_state@1` owns its clocks, counters and retained samples. The renderer
extrudes immutable sampled strips into textured ribbons. There is no particle
entity, GPU history or gameplay RNG involved.

Use this for projectile wakes, moving weapon tips and motion streaks. This slice
does not include trail collision, lighting, vertex programs or atlas animation. [CPU particle-attached trails](particle-trails.md) reuse
this renderer with separate birth identities and the shared point budget.

Optional [soft intersections](soft-trails.md) fade billboard ribbons into opaque
geometry using the existing view depth. XY ribbons retain painter ordering.

## Authored source

These are the default field values. Use [guarded trail authoring](../guides/trails-authoring.md)
to discover, prepare and preview a complete source before publishing it.

```json
{
  "capacity": 128,
  "autoplay": false,
  "space": "world",
  "dimension": "billboard",
  "sample_target": null,
  "sample_offset": [0, 0, 0],
  "sample_interval_ticks": 1,
  "min_distance": 0.01,
  "break_distance": 10,
  "lifetime_ticks": 90,
  "width": [
    { "time": 0, "value": 0.08 },
    { "time": 1, "value": 0 }
  ],
  "color": [
    { "time": 0, "value": [1, 1, 1, 1] },
    { "time": 1, "value": [1, 1, 1, 0] }
  ],
  "texture": null,
  "blend": "alpha",
  "layer": 0
}
```

The owner requires Transform. `sample_target` is an optional live UUID reference
to another Transform, including an animated joint. It remains live while paused,
stopped or dormant, participates in prefab remapping and persistent-group closure,
and cannot be deleted while the emitter still references it. Rebinding a source
requires an explicit restart, which discards its old history. To discard the tail
and release the reference, despawn the owner or remove both `TrailEmitter` and
`TrailState` in the same complete live edit. Removing only the emitter would leave
invalid retained state. An authored source without retained state needs only the
emitter removed.

`sample_offset` belongs to the sampled target's local frame, or the owner frame
when no target is given. `texture` is an optional content-addressed image ID, using
the whole PNG/JPEG. Dormant texture dependencies still ship in exports.

| Quantity                | Bound                                                 |
| ----------------------- | ----------------------------------------------------- |
| Emitters                | 32 per complete world                                 |
| Reserved history        | 2–128 points per emitter; 4,096 total                 |
| Lifetime                | 2–3,600 playing ticks                                 |
| Sample interval         | 1–60 emitting ticks, strictly less than lifetime      |
| Minimum distance        | 0–1,000 world metres                                  |
| Automatic break         | Greater than minimum distance, at most 100,000 metres |
| Offset                  | Each coordinate within ±1,000                         |
| Width/color curves      | 2–16 increasing keys, required endpoints 0 and 1      |
| Width                   | 0–100 world metres, independent of owner scale        |
| Linear RGBA             | Each channel 0–1                                      |
| Layer                   | −10,000–10,000                                        |
| Stored/presented points | Finite coordinates within ±10,000,000                 |

Frames must be finite, bounded, affine and invertible, even while dormant. These
checks apply to both owner and target; nonuniform affine scale is supported.

## Frames and sampling

World mode stores the sampled world point. Later owner or target motion cannot
move that history. Local mode stores the point transformed through the owner's
inverse matrix, then presents the retained history through the current owner
matrix. A moving child tip can therefore make a local ribbon which follows its
owner later. Moving a local emitter's own fixed offset cannot create relative
motion: use a separate moving target for that effect.

Distance thresholds compare the new world point to the last retained point as
currently presented. Local-owner motion transports existing history; relative
target motion creates new samples. A distance greater than `break_distance`
starts a new strip. Otherwise, distance must be positive and at least
`min_distance`; exact duplicates are skipped even when the minimum is zero.
Explicit breaks and empty histories accept the next sample unconditionally.
Sparse motion and teleports never invent intermediate points.

`features.trails` runs after solved rig/IK, both installed physics steps and game
controls. Both Features/Physics plugin installation orders retain these edges.
It advances the playing clock, expires old points, then samples when the old
emission clock is divisible by the interval. The first emitting update is due.
Newborn age is zero. At capacity, recording evicts the oldest point so the head
follows the newest motion. One-point strips remain state but render no geometry.

## Controls and source changes

Typed Rust controls return `Result<(), String>` and run before `features.trails`:
`play_trail`, `pause_trail`, `stop_trail`, `restart_trail`, and `break_trail`.

[Scene sequences](sequences.md) expose the same five controls as typed `trail`
cues. Cues run before trail sampling and never record points themselves. Forward
seeking delivers controls in order, then the next real update samples only the
final pose; suppressed scrubbing delivers no controls. Sequence completion does
not implicitly stop an emitter.
The builtin [behavior commands](behaviors.md) below take no arguments. Omit
`target` to control the behavior owner, or use a binding name from the behavior's
explicit entity table; a raw UUID is not a call target. Controls change state only;
they never sample or change a transform.

| Control | Behavior capability | Effect                                                                                                                                                                                                            |
| ------- | ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Play    | `trails.play`       | Resume playing and emitting, preserving both clocks/history; resume from pause/stop starts a new strip. Already active play is idempotent.                                                                        |
| Pause   | `trails.pause`      | Freeze ages and emission phase; preserve emission intent and mark the next sample as a new strip. Local points still follow the owner.                                                                            |
| Stop    | `trails.stop`       | Start or continue aging/draining existing points, including from pause; freeze emission phase and mark the next sample as a new strip.                                                                            |
| Break   | `trails.break`      | Mark the next accepted sample as a new strip without enabling playback or consuming a serial.                                                                                                                     |
| Restart | `trails.restart`    | Validate the complete current source/frames, bind its hash, clear history/counters/clocks, and begin playing/emitting. First admission uses generation 0; restarting an existing state increments its generation. |

Source changes require restart. Reconciliation initializes new emitters but does
not advance time, record samples or silently reset existing history. A complete
live edit must change source and restart together. No-op candidates preserve exact
checkpoint bytes. World-space history stays where recorded through zero-time
travel; local history follows the current composed owner frame.

## Checkpoints and observations

Every retained sample contains its serial, original strip serial, world birth
tick, playing/emission birth clocks and stored point. A strip's original first
serial remains its identity after that point expires. This historical motion
cannot be regenerated from a seed.

Restore binds source hash, capacity and frames, then checks these invariants:

- Attempts equal the number of due emission ticks, computed without an
  overflowing rounded-up addition; attempts equal recorded plus skipped.
- Recorded equals next serial and expired plus trimmed plus live count.
- Expiry/trim remove only the oldest prefix, so retained serials form the exact
  contiguous suffix ending immediately before next serial.
- A later strip-ID change equals that point's own serial. A retained first strip
  can refer to an already expired prefix.
- Birth clocks strictly increase. Clock deltas from admission through completed
  births to the current world obey `emission delta <= playing delta <= world delta`.
- A point's serial cannot exceed its due-attempt ordinal; birth phases match the
  authored interval and retained ages remain below lifetime.

All arithmetic is checked before deriving allocations or indexes. Exhausted
serials/generation return errors rather than wrapping. These are consistency
checks; they do not authenticate historical user motion or trusted controls.

`inspect_trails` returns bounded identity, dependency, playback, live-count and
counter observations without dumping point history. `extract_trails` returns
immutable `TrailRenderStrip` values in stable emitter/strip/point order. Neither
function advances clocks or consumes random state.

## Presentation

Each `TrailRenderPoint` supplies world position, full width, linear RGBA and U.
Age curves sample in Rust. U is normalized cumulative world-space arc length of
the current surviving strip; V spans its width. Tail expiry and local-owner scale
can stretch the image. Adjacent identical presented points collapse only in the
projection. Breaks never join. Width remains in world metres for both XY and
camera-facing dimensions.

Rendering uses butt caps and shared-edge clamped miters, with offset at most twice
the local half-width. Very short adjacent segments further narrow the corner;
near reversals and camera-parallel tangents split geometrically. These limits
only affect rendering, not history. Shared edges avoid overlapping independent
alpha quads. Sampling stays on authoritative fixed ticks even when ordinary
entities use interpolated presentation.

## Isolated authoring preview

[Public inspect/prepare/preview operations](../guides/trails-authoring.md) preserve original
scene/catalog guards. Discover their contract with
`engine discover --project ROOT --request REQUEST.json` using:

```json
{ "operation": "get", "kind": "operation", "name": "trails" }
```

Prepare returns a complete candidate and exact publication operations; preview
motion is returned separately and never becomes a persistent game edit. The
selected application's full candidate scene/assets validate before isolation.

`preview_trails(&Scene, emitter, &TrailPreviewRequest)` retains the union of owner
and target transform ancestries, forces autoplay only in the detached source and
runs no game startup/callbacks. `build_trail_preview` exposes the same isolated
engine for saved-continuation verification. Its request-specific identity and
hash-named stimulus registration prevent restoring a different motion request
under the original catalog.

Preview defaults are `ticks: 60`, `motion: null` and `break_ticks: []`.
Requests allow 0–600 ticks, up to 64 sorted local-translation keys (first at tick
zero), and up to 64 sorted explicit break ticks in 1–600. Rust linearly samples
motion before each trail update. Key zero sets the initial detached pose;
completed tick N samples key N. Rotation/scale remain authored. Motion controls
the target, or owner when no target is authored. Moving local previews require a
distinct target. A distinct ancestor can still be stationary relative to the
owner; a one-point result is reported honestly.

## Verification

Focused tests cover capacity/expiry, duplicate thresholds, affine frames,
pause/stop/resume breaks, clock/serial tampering, source restarts, zero-time edits,
live targets and preview stimulus restoration. Runtime tests cover ordering with
both physics plugins, rig/IK and world travel. Run:

```sh
cargo test -p engine_features --test it --locked -- trails::
node crates/engine_features/examples/verify_trails.mjs
```

The helper builds matching native/Wasm fixtures, compares complete results and
writes `target/trails-{native,wasm,conformance}.json`. It includes a shared Rust
browser fixture and ordinary sequence-driven live scene. Browser/GPU checks must
run separately; native snapshots alone do not establish rendered correctness.

[Weighted transparency](area-transparency.md) optionally replaces center sorting for nonadditive 3D meshes, billboard particles and billboard trails. Additive effects follow resolve; XY painter ordering is unchanged. Shared triangle, radiance, device and target-memory limits apply.

[Fragment material effects](effect-materials.md) use the emitter’s `engine.surface@1`; geometry and histories retain this contract.
