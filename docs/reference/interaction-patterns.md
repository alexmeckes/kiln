# Reusable hold interactions

For agent-authored local top-down interactions, use the opt-in
[interaction recipe](../guides/interaction-recipe.md) to wire selection, input, prompt UI
and typed completion commands. The lower-level helper below remains available
for custom gameplay policies.

Use `engine_features::HoldInteraction` inside a game-owned registered resource or
component for terminals, switches, rescues and other fixed-tick hold actions.
The helper supplies bounded progress, interruption policies and a once-per-cycle
completion result. It installs no component, resource or scheduler automatically.
Target selection, eligibility, rewards and UI wording remain game rules.

The [complete plugin example](../../crates/engine_features/examples/support/interaction.rs)
connects world-space proximity, logical input, pause, reset, HUD binding and JSON
checkpoint continuation. Copy its registration and scheduling pattern into your
game plugin; replace its fixed actor/target IDs and activation effect. For authored
press-to-toggle mechanisms or sequence triggers, see [behaviors](behaviors.md).

## Choose the interruption policy

`HoldInteractionConfig::nearby(30)` requires 30 active held-input ticks (0.5 seconds
at 60 Hz). It retains partial work on release and cancels it on lost eligibility.
It counts simulation ticks, not elapsed wall time. Durations are 1–216,000 ticks.

| Intent | `on_release` | `on_ineligible` |
| --- | --- | --- |
| Nearby terminal; resume without losing partial work | `Retain` | `Reset` |
| Uninterrupted channel | `Reset` | `Reset` |
| Cumulative objective that retains work across visits | `Retain` | `Retain` |

Both policies use `InterruptedProgress`. When release and loss of eligibility
coincide, `on_ineligible` wins. Once complete, neither interruption clears it.
Only explicit `reset()` rearms it. Configuration is saved with the counter; use a
new helper for an intentional configuration change. The example's validator also
pins the policy and duration expected by its game code.

```rust,ignore
use engine_features::{HoldInteraction, HoldInteractionConfig, HoldOutcome};

// Construct once, then store in a registered serializable resource/component.
let mut interaction = HoldInteraction::new(HoldInteractionConfig::nearby(30))?;

// In the owning fixed-tick system, exactly once per active tick:
if interaction.step(eligible, context.input.action("interact") > 0.)?
    == HoldOutcome::Completed
{
    // Apply the game-owned reward or door request in this same callback.
}
let percent = interaction.progress_percent()?;
```

`Completed` is returned only on the tick that crosses the threshold. Subsequent
calls return `AlreadyCompleted`. Do not repeatedly award a reward from
`is_complete()`, or enqueue the completion for later without also checkpointing
that pending delivery. Keep effects inside registered simulation state; a callback
failure quarantines the runtime and does not roll back arbitrary writes or
external side effects.

## Eligibility and ordering

`within_interaction_radius(actor, target, radius)` checks inclusive point distance
with finite world positions and a positive finite radius. Read composed positions
from `world.world_matrix(id)?.w_axis.truncate().to_array()` so parent transforms
are included. For XY or XZ interactions, explicitly project both positions to the
chosen plane. Point distance does not imply line of sight, collider overlap or
reach through walls. Combine those game requirements into `eligible` as needed;
existing [physics interaction conditions](behaviors.md) cover contacts/sensors.

Select the target explicitly. For multiple candidates, use a deterministic game
rule such as distance followed by stable UUID. Do not advance every nearby target
from one held action unless that is the intended game mechanic. Choose what losing
the selected target means for its pending progress.

Schedule the owning system after the producer of the positions it reads (for
example `physics2d.step` or `physics.step`) and before `features.ui`. If completion
queues audio or another effect, also order it before that consumer. The helper
never moves a body. The example edits a **nonphysical** actor only to arrange test
positions; use the [physics reset recipe](top-down2d.md#restarting-or-respawning-an-actor)
for physical actors.

## Pause, save, reset and HUD

- Serialize the entire helper in a typed registered resource/component and call
  `interaction.validate()` in its validator. Also validate relationships with
  game-owned effects and HUD data. Do not accept a completed counter alongside an
  unissued reward if those must occur together.
- Use the shared [player controls](../architecture/player-controls.md). Pause freezes the owning
  schedule; do not approximate pause by stepping the helper with false input.
- Browser pause/load/resume clears physical held keys. The nearby policy retains
  work during the resulting neutral frames; players must press again to continue.
  A continuous channel deliberately cancels on the first active neutral tick.
- Call `reset()` for a deliberate restart/rearm, never just because a save loaded.
  Reset related game effects in the same callback. Serialize any reset-button edge
  latch too. The example ignores interaction input on the reset edge itself.
- Bind `engine.ui@1` to a registered resource field, such as `/hud`, and update that
  field before `features.ui`. `progress_percent()` gives integer 0–100 feedback.
  The helper supplies no screen layout or localization policy.

Exact checkpoints preserve partial progress, configuration, completion, effects
and reset edges. They retain the engine's normal build/scene compatibility rules;
this helper does not migrate saves. Manifest projects identify compiled game code;
manual builders must version their application identity when callbacks change.
Use [durable progress saves](../architecture/progress-saves.md) for an explicit cross-build contract.

## Verify the pattern

```sh
cargo test -p engine_features --test it --locked -- interaction::
node crates/engine_features/examples/verify_interaction_patterns.mjs
```

The verifier builds its own matching native and Wasm example, needs the pinned
Rust/Wasm target, Node and `.tools/bin/wasm-bindgen` (or `WASM_BINDGEN`), and writes
`target/interaction-patterns-{native,wasm,conformance}.json`. CI runs it too.
It compares the complete result exactly, including snapshots and JSON checkpoints:
out-of-range input, parented target coordinates, partial progress, frozen pause,
neutral resume, the completion threshold, once-only effects, resolved HUD text,
completed-save continuation, explicit restart and the saved restart latch.
Unit tests additionally cover each interruption policy and malformed saved state.
This is headless simulation/UI-binding evidence. It does not establish rendered
layout, physical device input or browser save storage; use the project's
[full verification workflow](../guides/game-verification.md) for those checks.

## Independent project and browser acceptance

Run the complete authoring proof after rebuilding the native CLI:

```sh
python3 scripts/check-interaction-project.py --output test-results/interaction-project-01
```

This creates a private `engine new` scaffold, compiles a game-owned consumer of
`HoldInteraction`, and authors a parented target, input map, actor, camera and HUD
through `engine apply`. It verifies exact publication retry and stale-guard
rejection, then runs the ordinary `engine verify` command with nine declared
scenarios. The complete suite checks range, release, the completion threshold,
partial/completed/paused save continuation and reset/rearm behavior.

The project hook uses physical arrow/E/R/Escape keys and the exported player's
save/load controls on both WebGL and WebGPU. It checks pause while holding E,
neutral resume, an IndexedDB save across a page reload, rendered HUD text,
completion without repeated effects, held reset and leaving range. Its actor is
nonphysical; this proof does not establish collision or movement-controller
behavior. The fixed target selection is deliberately game-owned.

Requires the pinned toolchains, SDK npm dependencies and Chromium described in
[game verification](../guides/game-verification.md). The output path must be new. The script
retains the authored project, guarded requests, scenarios, build/verification logs,
exported player and browser screenshots. On success or failure it removes compiler
caches and retains selected/recent publications through the shared
[storage policy](../guides/build-storage.md); use `--keep-build-cache` for an ongoing cache
investigation. Failed runs retain their source and diagnostics. `--timeout`
bounds each child command (default 1800 seconds).

The source fixture is in `scripts/fixtures/interaction-project/`: `interaction.rs`
is the game integration and `check-player.mjs` is an example verification hook.
The proof is an explicit acceptance command; the smaller helper conformance check
runs in SDK CI. Neither a retained old report nor a passing launch smoke check
establishes a later build's interaction behavior.
