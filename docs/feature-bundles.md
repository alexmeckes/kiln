# Focused UI and input composition

A game can install UI and physical input maps without installing animation, rigs,
audio, particles, terrain, navigation or behavior state machines. This is runtime
composition: the Rust modules still share `engine_features`. It is not a Cargo
feature gate or a promise of a smaller executable.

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

UI includes layout, styles, fonts, masks, viewports, world anchors, focus scopes,
popups, drag/drop, widgets, collection controls, progress and localization.
Their existing domain limits and device support remain in force; see
[UI](ui.md), [controls](ui-controls.md) and [collections](ui-collections.md).
The focused plugin does not install animation/sequencing to drive UI motion.

UI and input can be selected separately, or together in either installation
order. An action can be declared after the plugins, but must exist before world
admission. Missing bindings report the owning UI/input entity and action;
missing resources retain their named resource error. Input maps are not required
for UI message edits or externally supplied logical actions.

Install each plugin once with `EngineBuilder::add_plugin`, which rolls back a
failed installation. A runtime plugin already includes its type-only variant.
Do not first install the type-only variant or mix focused UI/input with
`FeaturesTypesPlugin`/`FeaturesPlugin`: overlapping ownership is rejected, without
leaving a partially changed builder. To obtain the larger composition, build a
new factory using the full bundle.

Logical actions, [contexts/buffering](input-contexts.md), pause and lifetime
ownership remain core primitives. Controller claims/feedback remain their
[separate explicit contract](controller-input.md). Selecting `InputPlugin` does
not invent contexts, actions, controller players or gameplay policy.

## Discovery and validation

Public plugin types live at the `engine_features` crate root. The immutable
catalog extensions `engine.ui.composition@1` and `engine.input.composition@1`
describe the focused selection and dependencies; they do not store game state.
The selected factory's component/resource catalog contains its actual contracts.
Normal project schema/discovery and scene validation therefore report only what
that application has installed. An authored component from an omitted domain
fails admission as unregistered; it never silently enables a domain.

Both focused type bundles share registration code with the full bundle. UI keeps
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

The focused UI and input capacities are the same as the full bundle: at most
256 UI elements and 256 input-map owners. Selected applications keep the existing
[validation read contracts](composition-scaling.md#live-validation-projection--2026-10-26);
custom scene callbacks remain conservative unless explicitly declared.

The full `FeaturesPlugin` remains the convenience bundle. Its descriptor names,
registration order, scheduling and saved-state behavior are preserved. Switching
an existing game to focused plugins changes its catalog/schedule and checkpoint
identity. Old full-bundle checkpoints are rejected; use the normal
[durable progress migration](progress-saves.md) for player progress. Never repin a
checkpoint to the new composition.

## Verification and measured work

```sh
cargo test -p engine_features --test feature_bundles --locked -j2
node scripts/check-feature-bundles.mjs test-results/NEW_DIRECTORY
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

Use the shared SDK target with two jobs and at least 12 GiB free. The helper
checks the evidence budget, retains complete JSON traces/report, and removes its
temporary Wasm bindings in `finally`. It creates no game or private build cache.
See [build storage](build-storage.md) for completed-test cleanup.
