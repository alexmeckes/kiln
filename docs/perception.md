# Sight, hearing and remembered targets

`engine.perception@1` is a reusable sensor, `engine.perception_target@1` marks
visible targets, and `PerceptionPlugin` samples producer-owned observations.
Install FeaturesPlugin first, the desired physics plugin before PerceptionPlugin,
then PerceptionPlugin. The bundled runtime and new project template install it automatically. Existing
custom project factories must include it explicitly. Authoring uses ordinary guarded
scene operations and focused component discovery; no game-specific rules are built in.

```json
{"dimension":"xy","range":20,"cone_cos":0.5,"forward":[1,0,0],
 "target_mask":1,"hearing_mask":1,"memory_ticks":120,
 "occlusion":true,"memberships":4294967295,"filter":4294967295}
```

The forward vector is a unit local direction, composed through the current world
transform and normalized. XY sensors require zero local Z and use planar distance;
XYZ sensors use 3D distance. `cone_cos` is the cosine of the cone half-angle, from
-1 (omnidirectional) to1. Range is0.001..10000m. Sensor and target positions must be
within ±100000m. Target `groups` defaults1 and `enabled` defaults true. A nonzero
intersection with `target_mask` admits the target. Self is excluded.

Optional sight occlusion queries completed dimensional physics geometry. Sensors
are ignored, collision groups use the existing mutual-filter contract, sensor and
target owners are excluded, and endpoints are inset0.0001m. A single ray tests the
target origin; partially visible bodies do not receive multi-point visibility.
Matching PhysicsPlugin/Physics2dPlugin is required even in an empty physical world.
The generic feature module depends on a versioned query service, not a solver.

Game systems call `emit_perception_sound(world, source, position, radius, strength,
groups)`. Emission validates a live source UUID and captures its position argument.
The event is historical after emission, so deleting its source does not erase the
sound. Radius is0.001..10000m and strength0..1. It is delivered on the next fixed
tick, independently of where the emitter runs in the current schedule. Self sounds
and nonmatching hearing masks are ignored. Hearing strength attenuates linearly to
zero at the radius. It is a gameplay event: Web Audio completion, acoustic DSP and
the diagnostic event ring never drive hearing. No hearing obstruction is inferred.

Each sensor retains up to16 targets. A visible target refreshes awareness to1 and
wins over a simultaneous sound. Otherwise the strongest same-frame sound refreshes
its position and strength. Unrefreshed memory ages one tick and decays linearly;
it disappears at `memory_ticks` (1..216000). Selection and overflow retention use
highest awareness, nearest remembered position, then UUID. No random or ECS-order
ties occur. History retains UUID provenance and last-known positions without
requiring targets to remain alive or loaded. It does not track unseen current poses.

`inspect_perception` returns the current completed state. Scheduled game decisions
use `perception_observation(world, sensor, context.tick)`, which admits only an older
completed sample. `perception.visible`, `perception.heard` and `perception.aware`
are registered behavior conditions, each with a numeric `minimum` threshold0..1;
they read this prior-tick frame and can target a named sensor binding. Perception
runs after behaviors and installed physics steps. The first behavior tick has no
observation. Game policy still chooses pursuit, attacks, factions and rewards.

The complete checkpoint includes pending sounds, sample geometry, physical blocked
bits, previous memory and resolved memory. Restore replays cone, sound, decay,
selection and truncation policy and rejects inconsistent outputs. Query bits are
recorded physical observations, not claims of cryptographic history. Zero-delta
edits preserve the existing frame; the next real tick samples changed geometry.
Changing a live sensor source requires an explicit removal of its runtime state
in the same candidate edit; initialization then starts empty memory. Dormant sensor
clocks rebase while relative memory ages freeze.

Limits:32 sensors,128 target entities,64 queued sounds,16 retained memories/sensor.
All target declarations count, including disabled targets. At most4096 sight rays
and2048 sound tests run per tick; ray traversal is additionally bounded by the
physics collider limit. Overflowing declarations/queues fail explicitly; only
memory retention uses the documented ranked selection. These are work bounds,
not a measured frame-time guarantee. No GPU/browser/device implementation is added.

Verification: `cargo test -p engine_features --test it --locked -- perception::`, physics
`--example perception3d` and physics2d `--example perception2d`, and
`node scripts/check-perception.mjs test-results/NEW-PROOF`. The helper reuses SDK
native/release-Wasm caches and compares exact complete snapshots/checkpoints.

For opt-in fair per-tick sight work limits and explicitly dated observations,
see [budgeted perception](perception-budgeted.md). Default sampling remains
complete each perception update. Target positions are shared within that immutable
boundary, and physical occlusion uses the filtered early-exit boolean ray query.
