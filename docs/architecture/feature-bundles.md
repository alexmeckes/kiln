# Focused feature composition

A game can install UI and physical input maps without installing animation, rigs,
audio, particles, terrain, navigation or behavior state machines. This is runtime
composition: the Rust modules still share `engine_features`. It is not a Cargo
feature gate or a promise of a smaller executable.
Property targets and runtime tweens are also independently selectable, so UI can
animate without installing sequence playback, rigs or other feature domains.
Audio sources and cue mixing can be selected independently as well.

## Authored keyframe animation

Install `engine_features::AnimationPlugin` to play authored transform and material
tracks. It registers `engine.animation@1`, `engine.animation_state@1` and the
`features.animation` tick system. Register the 3D physics plugin first when
animation must run before its physics step. For schema inspection alone, choose
`AnimationTypesPlugin`. The full `FeaturesPlugin` already includes the player.

Both compositions check that the entity owns the target for every track.
Startup and entity reconciliation initialize new clips at their first pose.
Restoring an exact checkpoint preserves the sampled pose and playback position.
Game controls can call `play_animation`, `pause_animation` and `seek_animation`.
The existing `feature_demo` exercises a looping clip with all six properties
alongside focused input, audio and UI. Run
`node crates/engine_features/examples/verify_features.mjs` to compare native and
Wasm playback and save continuation.

## Select the contracts explicitly

```rust
use engine_core::EngineBuilder;
use engine_features::{InputPlugin, UiPlugin};

let mut builder = EngineBuilder::new();
builder.register_action("confirm", "Confirm selection", 0., 1.)?;
builder.add_plugin(UiPlugin)?;
builder.add_plugin(InputPlugin)?;
// Register game-owned resources and behavior before building the scene.
```

| Plugin | Installs | Application responsibility |
| --- | --- | --- |
| `UiTypesPlugin` | UI component descriptors, validators, asset/reference declarations and UI-owned resource types | Authoring only; no initialization, reconciliation or ticking. |
| `UiPlugin` | `UiTypesPlugin`, UI startup/reconciliation, four existing UI systems and restore validation | Register button/virtual-control actions and bound resources. Supply host rendering/input adapters. |
| `InputTypesPlugin` | `engine.input_map@1` and its authored bounds | Authoring only; no runtime action checks. |
| `InputPlugin` | `InputTypesPlugin` and action checks at startup, entity reconciliation, completed ticks and restoration | Register every mapped logical action; hosts call `map_inputs` on device samples. No scheduled input system is added. |
| `PropertyTargetsPlugin` | Shared immutable typed property adapters | Install the target's component owner separately. No components, state or systems are added. |
| `TweenPlugin` | Saved tween ledger, ownership-scope adapter, invariant validator and `features.tweens` | Install property targets first; select UI, clocks and ownership scopes as needed. |
| `PrefabTypesPlugin` | Anchored prefab instances, composition links and paired ownership checks | Install the component owners used by the template. Prefab metadata adds no scheduled systems. |
| `AnimationTypesPlugin` | Authored keyframe clips, playback state and track target validation | Transform, shape or material on each target entity. |
| `AnimationPlugin` | `AnimationTypesPlugin`, clip initialization, reconciliation, playback and restore validation | Game code owns playback controls. |
| `AudioTypesPlugin` | Source/mixer/environment types, validators and declared asset dependencies | Authoring only; no transport initialization or ticking. |
| `AudioPlugin` | `AudioTypesPlugin`, transport/mixer initialization, reconciliation, two systems and restore validation | Supply assets/devices through the host; select physics explicitly for physical occlusion. |

UI includes layout, styles, fonts, masks, viewports, world anchors, focus scopes,
popups, drag/drop, widgets, collection controls, progress and localization.
Their existing domain limits and device support remain in force; see
[UI](../reference/ui.md), [controls](../reference/ui-controls.md) and [collections](../reference/ui-collections.md).
The focused UI plugin does not install animation/sequencing to drive UI motion.
Select the tween plugin below when interpolation is needed.

UI and input can be selected separately, or together in either installation
order. An action can be declared after the plugins, but must exist before world
admission. Missing bindings report the owning UI/input entity and action;
missing resources retain their named resource error. Input maps are not required
for UI message edits or externally supplied logical actions.

Use `builder.has_tick_system("physics.step")` when a plugin needs to add a
schedule edge to a previously registered tick system. The lookup includes trusted
and checked tick callbacks. Startup and reconciliation callbacks have separate
schedules. The result reflects the builder at the point of registration.

Measure full-plugin registration on the existing controls fixture with
`cargo run --release --locked -j2 -p engine_features --example plugin_assembly_allocations`.
Each sample reports requested allocations and bytes during registration, time
through the first tick, the catalog fingerprint and checkpoint checksums before
and after a four-tick save continuation.

Install each plugin once with `EngineBuilder::add_plugin`, which rolls back a
failed installation. A runtime plugin already includes its type-only variant.
Do not first install the type-only variant or mix focused UI/input with
`FeaturesTypesPlugin`/`FeaturesPlugin`: overlapping ownership is rejected, without
leaving a partially changed builder. To obtain the larger composition, build a
new factory using the full bundle.

Logical actions, [contexts/buffering](../reference/input-contexts.md), pause and lifetime
ownership remain core primitives. Controller claims/feedback remain their
[separate explicit contract](../reference/controller-input.md). Selecting `InputPlugin` does
not invent contexts, actions, controller players or gameplay policy.

## Add property interpolation

```rust
use engine_features::{PropertyTargetsPlugin, TweenPlugin, UiPlugin};

builder.add_plugin(UiPlugin)?;
builder.add_plugin(PropertyTargetsPlugin)?;
builder.add_plugin(TweenPlugin)?;
```

`PropertyTargetsPlugin` installs the existing `SequenceTargetRegistry` with its
stable builtin vocabulary. Despite the legacy name, the registry does not require
sequence playback. Registration is idempotent and preserves a custom registry
installed first; see [custom adapters](../reference/sequences.md#register-plugin-targets).
This shared provider can also precede the full bundle without changing its
catalog. Custom adapters must be installed before any tween scheduling, whose
write declarations are derived from that immutable registry.

Target vocabulary and available components are distinct: a `ui.offset` adapter
does not install `UiMotion`, and registering `camera.offset` does not install
a follow-camera owner. Target inspection reports unavailable components, while admission rejects
missing properties/components, mismatched values, bounds and competing owners.
Use `UiPlugin` for UI, and add `engine.ui_motion@1` to the animated entity for
`ui.offset`. Responsive layout still owns authored rectangles; the offset applies
after layout without taking over that ownership.

`TweenPlugin` requires the property registry first and adds one scheduled system
and one checkpointed resource. It shares execution, clamping, cancellation and
restore validation with `FeaturesPlugin`. It adds no sequence, skeletal
animation, audio or particle component types. Do not mix it with either full
feature bundle or install it twice; `add_plugin` rejects those combinations
transactionally. UI and tween plugins can be installed in either order once the
property registry is available.

Use [runtime tween controls](../reference/runtime-tweens.md) from startup, an edited candidate,
or a system ordered before `features.tweens`. Ordinary gameplay tweens freeze on
player pause. Install `TimePlugin` and then `TweenDomainsPlugin` after tween
playback for named clocks; each selected clock adds its own scheduled callback.
`OwnershipScopesPlugin` is needed only for scoped requests. Neither cancellation
nor restoration reapplies a property, and destroyed target incarnations cannot
write a later entity with the same UUID. Arbitrary trusted component writes are
not automatically mediated: callers must honor target ownership.

The focused tween schedule omits the full bundle's `features.sequence` ordering
edge because that callback is absent. The full bundle retains its original edge
and catalog. Catalog changes still invalidate exact checkpoints; a focused tween
factory cannot load an old UI-only or full-bundle checkpoint by repinning it.

## Add sound without the full bundle

```rust
use engine_features::AudioPlugin;
builder.add_plugin(AudioPlugin)?;
```

Audio can run alone or with the focused UI/input/tween plugins. It installs source
transport, cue admission, buses, ducking, music, listeners, acoustic boxes and
rooms. The same public [audio APIs](../reference/audio.md) control both compositions. It does
not install devices, load files, enable physics or register animation/VFX/UI.
Use `AudioTypesPlugin` instead for authoring-only registration; do not combine it
with the runtime variant or either full bundle. `add_plugin` rejects overlapping
ownership transactionally. The `engine.audio.composition@1` catalog extension
records this selection and its optional dependencies.

`audio.initialize` and `audio.reconcile` initialize missing transport state without
resetting existing voices, fades or clocks. Game startup can order after
`audio.initialize`; tick controls belong before `features.audio` or
`features.audio_mixer` as appropriate. The pure world validator also runs at
startup, completed ticks, candidate edits and restore. Restoration validates
retained audio without reissuing cue requests or restarting playback. Normal
checkpoint composition/source identity rules still apply.

Limits remain one mixer and 128 authored source owners; the host's separate
64-voice/device budgets are unchanged. Source spatialization requires a transform.
Physics occlusion additionally requires an explicit listener and the matching
registered XY/XYZ physics query service; ordinary nonphysical audio needs no
solver. These checks never enable a missing subsystem automatically.

Every authored cue variant, optional imported reverb impulse and legacy source
keeps its declared audio asset dependency, including dormant cues. Project/host
asset validation and decoding remain authoritative: installing the plugin does
not prove that referenced files exist or are supported on a selected device.
Device completion and callbacks never advance simulation state.

## Discovery and validation

Public plugin types live at the `engine_features` crate root. The immutable
catalog extensions `engine.ui.composition@1`, `engine.input.composition@1` and
`engine.audio.composition@1`
describe the focused selection and dependencies; they do not store game state.
The selected factory's component/resource catalog contains its actual contracts.
Normal project schema/discovery and scene validation therefore report only what
that application has installed. An authored component from an omitted domain
fails admission as unregistered; it never silently enables a domain.

The focused type bundles share registration code with the full bundle. UI keeps
its existing four ordered systems (`features.ui_drag`, `features.ui_widgets`,
`features.ui_locale`, `features.ui`) and source/state validation. Startup and
entity reconciliation initialize missing UI state without resetting existing
edits or locale revisions. Restore validates retained state without replaying
widget messages, drag effects or device input. Pause still belongs to the kernel.
Custom startup callbacks can order themselves before `ui.initialize` when they
populate bound resources. The focused reconciliation callback is `ui.reconcile`;
input checks use `input.validate` and `input.reconcile`. These names appear in
the selected catalog.

The core's historically named restore validators also run after startup,
completed ticks and candidate edits. Focused UI/input retain those invariant
checks; the callback counts below count scheduled systems, not validators.

Focused plugins and the full bundle both support up to 1,024 UI elements
and 256 input-map owners. Selected applications keep the existing
[validation read contracts](../history/composition-scaling.md#live-validation-projection--2026-10-26);
custom scene callbacks remain conservative unless explicitly declared.

The full `FeaturesPlugin` remains the convenience bundle. Its descriptor names,
registration order, scheduling and saved-state behavior are preserved. Switching
an existing game to focused plugins changes its catalog/schedule and checkpoint
identity. Old full-bundle checkpoints are rejected; use the normal
[durable progress migration](progress-saves.md) for player progress. Never repin a
checkpoint to the new composition.

## Verification and measured work

```sh
cargo test -p engine_features --test it --locked -j2 -- feature_bundles::
node scripts/check-feature-bundles.mjs test-results/NEW_DIRECTORY
node scripts/check-feature-bundles.mjs test-results/NEW_TWEEN_DIRECTORY --tweens
node scripts/check-feature-bundles.mjs test-results/NEW_AUDIO_DIRECTORY --audio
```

The proof reuses `scripts/fixtures/ui-controls.scene.json`, adding an input-map
owner in memory. Both compositions use the same explicit actions, core input
context and pause controls. It covers all five widget types, accepted/rejected
edits, stale revisions, locale fallback, mapped held/released inputs, pause/resume
and saved continuation. Complete native/Wasm catalogs, snapshots, checkpoints and
layout reports must match at 17 boundaries per composition. Across compositions,
the complete scene, events, layout and every resource selected by the focused
composition must match; unrelated full-bundle resources and identities differ.

Eight traced idle ticks count actual scheduled callbacks. Each trace is checked
against ordinary untraced continuation. This avoids interpreting a busy machine's
wall-clock noise as an optimization. The proof also records component/resource
counts and initial serialized checkpoint size, and requires all four measures to
be smaller in this fixture. It does not measure allocations, frame rate, GPU
cost, startup time or executable size.

Recorded on November 1, 2026 with this UI-controls fixture and the same explicit
input-context/pause plugins in both compositions:

| Measure | Full bundle | Focused UI/input |
| --- | ---: | ---: |
| Registered components | 142 | 58 |
| Registered resources | 17 | 6 |
| Actual callbacks per idle tick | 26 | 4 |
| Initial checkpoint JSON bytes | 10,871 | 10,195 |

These measurements describe that fixture/build, not every game or future version.

The `--tweens` extension uses the same UI fixture with two motion offsets. It
compares focused and full compositions through gameplay pause, a fractional
independent clock, exact completion, scoped cancellation, reject/replace/cancel,
destruction and same-UUID recreation. Every operation also runs on a JSON-restored
candidate; complete native/Wasm catalogs, snapshots, checkpoints and layouts must
match at 11 boundaries per composition. The fixture measures UI/input alone,
focused tweens and the full bundle with the same core time/scope plugins. Its
independent clock accounts for a second tween callback; it requires one added
resource and no added component types over UI/input alone. Callback counts exclude
invariant validation; no wall-clock or device performance is inferred.

Recorded on November 1, 2026 for this tween fixture (including its one independent
clock and the same core time/scope plugins in all three configurations):

| Measure | UI/input alone | Focused with tweens | Full with tweens |
| --- | ---: | ---: | ---: |
| Registered components | 58 | 58 | 142 |
| Registered resources | 8 | 9 | 19 |
| Scheduled callbacks per idle tick | 4 | 6 | 27 |
| Checkpoint JSON bytes after four idle ticks | 10,475 | 10,527 | 11,151 |

The `--audio` extension reuses the existing mixer fixture and adds one legacy
source. It compares complete native/Wasm catalogs, snapshots, checkpoints and
resolved mixes at 19 boundaries per composition, with 18 JSON-text save
continuations. Controls cover cue decisions, music/bus fades, mixer/player pause,
stop/restart, destruction and same-UUID recreation. Read-only mix extraction must
leave checkpoint state unchanged. The separate browser/native audio checks
exercise shared device adapters; CPU parity alone does not prove output.

Recorded on November 1, 2026 with the same fixture controls and player pause:

| Measure | Full audio fixture | Focused audio fixture |
| --- | ---: | ---: |
| Registered components | 142 | 38 |
| Registered resources | 16 | 4 |
| Scheduled callbacks per idle tick, including fixture controls | 27 | 3 |
| Initial checkpoint JSON bytes | 5,859 | 5,112 |

Audio itself contributes two callbacks; the third is the fixture's control
system. These counts do not measure device costs, frame rate or executable size.

Use the shared SDK target with two jobs and at least 12 GiB free. The helper
checks the evidence budget, retains complete JSON traces/report, and removes its
temporary Wasm bindings in `finally`. It creates no game or private build cache.
See [build storage](../guides/build-storage.md) for completed-test cleanup.
