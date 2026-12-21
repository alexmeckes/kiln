# Runtime property tweens

`TweenPlugin` installs bounded, runtime-created property tweens after
`PropertyTargetsPlugin` (or a custom target registry). `FeaturesPlugin` continues
to install the same mechanism as part of its full bundle. See
[focused composition](../architecture/feature-bundles.md#add-property-interpolation) for dependency
and save-identity rules. Game code calls
`start_tween` with a registered `SequenceTarget`, immutable end value, positive
duration and easing. Start captures the target's current typed value. No authored
sequence entity or game-specific component is required.

```rust,ignore
use engine_features::{start_tween, SequenceTarget, SequenceValue, SequenceEasing,
    TweenRequest, TweenConflict, TweenClock};

let ticket = start_tween(world, TweenRequest {
    target: SequenceTarget {
        entity_id: visual_anchor_id.to_string(),
        property: "transform.translation".into(),
        parameter: None,
    },
    end: SequenceValue::Vec3([4., 2., 0.]),
    duration_ticks: 30,
    easing: SequenceEasing::SmoothStep,
    conflict: TweenConflict::Reject,
    clock: TweenClock::Gameplay,
    scope: None,
})?;
```

Call controls from a system ordered before `features.tweens`, startup, or
`Engine::edited_candidate`. Admission captures values without sampling a clock or
writing a property. The next tween-system execution samples progress. Runtime
IDs are scene-local, monotonically increasing and never recycled. Store a ticket
in registered game state when controls must survive a save. `tween_observation`
returns the retained captured values, target incarnation and progress;
`cancel_tween` immediately releases the target while holding its latest value.
Completion writes the exact requested end value, including for `step` easing,
and immediately releases the target. Neither outcome retains a terminal receipt;
an absent observation means the ticket no longer owns work. Applications can
retain separately bounded history when their policy requires it.

## Registered targets and ownership

Tweens share the [sequence target registry](sequences.md): scalar, vec2, vec3,
vec4 and normalized quaternion values, registered bounds, parameterized material
overrides, component validation and declared write paths. Quaternion interpolation
uses the registry's shortest-arc normalized interpolation. Easing includes `linear`,
`step`, `ease_in`, `ease_out`, `smooth_step`, and the parameterized `back_in`,
`back_out`, `back_in_out` and `spring` curves. In Rust, use variants such as
`SequenceEasing::BackOut { overshoot: 1.70158 }`; JSON uses an object such as
`{"back_out": {"overshoot": 1.70158}}`, not the string `"back_out"`.
See [curve parameters and bounds](ui-stylized.md#b-overshoot-and-spring-easing).
The engine does not interpret
arbitrary JSON pointers or infer targets from component field names.

The catalog extension `engine.runtime_tween_contract@1` describes the runtime API,
limits, clocks and ownership. `engine.sequence_targets@1` contains available typed
property descriptors. Ordinary `engine schema` and focused discovery expose the
registered catalog without running game startup.

A target's overlapping declared writes have one tween owner. `Reject` refuses an
existing tween. `Replace` validates the complete replacement, captures the current
value and removes conflicting tweens atomically. Invalid replacement requests do
not consume IDs or cancel earlier work. A stale ticket cannot cancel a replacement.
Disjoint registered fields on one component may have independent tweens.

Authored sequence ownership always rejects admission, including paused and
completed sequences. Replacement cannot take a sequence's property. Physical
transforms, rig-owned joints, legacy keyframe tracks, responsive UI rectangles and
other restrictions enforced by registered adapters retain their authority. Target
ownership is checked again before each sample. Trusted game systems must honor
these declared properties too; raw component writes are not an ownership broker.
Callbacks that return errors must propagate them so the runtime is quarantined.
Use `edited_candidate` for interactive controls that need transactional failure.

## Clocks, pause and scopes

Target activation does not suspend or release a runtime tween. Its ticket retains
property ownership and follows its selected clock even while the target or an
ancestor is inactive. Use explicit cancellation or an ownership scope when an
action lifetime should retire the tween. Visibility does not affect progress.

The default `Gameplay` clock advances by one whole tick per execution of
`features.tweens` and freezes during registered player pause. It is independent of
subsystem animation clocks. Zero-time edits and restore do not advance it.

Named time domains are explicit opt-in:

```rust,ignore
// Install TimePlugin and TweenPlugin (or FeaturesPlugin) first.
builder.add_plugin(engine_features::TweenDomainsPlugin {
    domains: vec!["ui".into()],
})?;
// On the request:
request.clock = TweenClock::Domain { name: "ui".into() };
```

Each selected domain must exist in `TimePlugin`. Its system runs with `Always`
processing before sequences. Progress uses saved integer domain subticks (1024
per tick), preserving fractional scales and exact paused continuation. Independent
domains can advance on paused step calls; follow-player domains freeze with the
player. Domain pause and zero scale freeze progress. Hosts still need to send the
accepted steps described in [time domains](../architecture/time-domains.md). No wall time or device
clock enters interpolation. Changing domain declarations changes catalog identity.

Optional `scope` attaches a tween to an existing live ownership scope. The target
may differ from the scope owner; both incarnations retain their separate meaning.
Cancelling an action or ancestor removes attached tweens synchronously, holds their
current values and releases ownership/capacity. Scope release needs no tween
acknowledgement. Expired scope owners use the core's accepted-boundary cancellation,
including paused calls. Target incarnation expiry is settled when the tween
updater next runs; same-UUID recreation never receives an old tween's write.

Core exposes `EngineBuilder::register_scope_adapter` for this bounded subsystem
adapter. Its callbacks only retire attached pending work and report retained
references. They must not run gameplay or publish effects; ordinary gameplay does
not need to register adapters to use tweens.

## Bounds and checkpoints

There are at most 256 simultaneous tweens, durations of 1–216000 ticks, a 512 KiB
serialized ledger bound including scope metadata, and serials within the exact
JSON integer range. Admission validates before replacing any existing record.
Completed/cancelled records release capacity immediately. Entity generations,
registered target bounds and time-domain declarations also validate on restore.

`engine.runtime_tweens@1` is a private scene-scoped resource. Saves retain IDs,
captured start/end, easing, target incarnation, scope, domain baseline and exact
progress. Restore validates without executing cancellation, reading a replacement
start value, sampling a clock or writing properties. Live targets must match their
recorded sample; malformed clocks, future incarnations, conflicting writers and
closed scope bindings are rejected. Expired target/scope owners remain saved
history until their ordinary accepted boundary. Whole-scene archives retain the
ledger; entity-only travel does not transfer tickets or scope handles.

## Verification

```sh
cargo test -p engine_features --test it --locked -- runtime_tweens::
CARGO_BUILD_JOBS=2 node crates/engine_features/examples/verify_runtime_tweens.mjs
```

The engine-only `runtime_tweens_demo` fixture runs natively and as Node-Wasm with
one unowned visual anchor. It compares the complete catalog, ten snapshots and
checkpoints, fractional independent-domain advancement while player-paused,
JSON-restored continuation and final ownership release. The verifier reuses the
workspace compiler target and removes temporary Node bindings. It creates no
game or private compiler cache. These are deterministic simulation checks; they
do not establish browser pixels, native devices or GPU performance.
