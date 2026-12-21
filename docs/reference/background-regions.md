# Offscreen region models

`engine.world_background@1` advances explicitly declared reduced models while
regions are unloaded. It does not run archived ECS, physics, behavior trees or
rendering. A model can represent stock regeneration, cooldowns or strategic
progress; the game decides how that value relates to actual entities.

Author the policy beside `engine.world@1` on the root's metadata entity:

```json
{"engine.world_background@1":{"regions":{
  "7f000000-0000-4000-8000-000000000002":{
    "model":"engine.rates@1", "period_ticks":60,
    "initial":{"channels":{"stock":{
      "value":0,"per_tick":1,"minimum":0,"maximum":1000
    }}}
  }
}}}
```

Region keys are declared source scene UUIDs, including additive layers. There
are at most 32 regions, periods 1–3600 simulation ticks, 16 KiB per typed value and
512 KiB total session state, including pinned initial values. The built-in rate
model has 1–64 named integer channels. Values, rates and bounds are within ±1e9;
updates add `per_tick * elapsed_ticks` and clamp to the declared bounds. Units
are game-defined. This is simulation time, never wall time or time spent with
the app closed.

The policy opts the campaign into a continuous world clock. An unloaded region
accumulates ticks and updates when its period completes. Active base scenes and
loaded additive layers do not advance their offscreen model. Entering a region
flushes its pending remainder inside the isolated prepared candidate before
feature/behavior admission. Cancelling or failing admission discards those
candidate values; the active session is unchanged. Pure callbacks may therefore
run again when another candidate is prepared. Retained base/layer entities still
follow their archive policy; they are not implicitly edited from model values.

## Explicit game handoff

Read `BackgroundState` from the world. Each record contains its typed JSON
`value`, `pending_ticks`, total `simulated_ticks`, `revision` and `loaded` status.
Game startup that reads entry values must run after `background.initialize`;
layer reconciliation must run after `background.reconcile`. Tick logic that
reads current offscreen updates runs after `background.update`. The built-in
behavior schedule already follows that update.

While a region is loaded, game code can use
`background::replace_loaded(world, region, observed_revision, &typed_value)`.
It validates the registered model and rejects stale revisions or writes to an
unloaded region. Capture the game's coarse state before requesting departure;
explicitly apply it to entities on entry if that is the game's policy. No UUID
remapping, entity mutation or physics restoration is inferred from a value.

Pending time, model values, revisions and membership are session-scoped exact
checkpoint state. They transfer across travel, supersede archived copies, and
survive saves. Pause and pending world admission advance no model ticks. Durable
progress migration is separate: games may explicitly project desired model
values into their own progress schema, but cannot seed the reserved session
resource through progress overrides.

## Custom models

Create `BackgroundModels::default()`, then `register::<T>(name, descriptor,
validate, advance)` and `install(&mut builder)` before `FeaturesPlugin`.
`advance(&T, elapsed_ticks) -> Result<T, String>` is a pure deterministic value
transformation; it has no `EngineWorld` parameter. Register a versioned descriptor
because code semantics participate in application identity. At most 32 models
(including the builtin) are registered. The extension descriptor is limited to
64 KiB. Validators run during authoring; advancement never does.

Callbacks are trusted Rust and must be bounded, free of I/O, wall time, external
mutable state and gameplay RNG. A callback error during a tick quarantines the
runtime; the complete batch of model values publishes only after successful
validation. Runtime candidate failures remain isolated. The engine does not
sandbox malicious callbacks or prove that custom stepping is associative; a
custom model must define how partial entry flushes affect its own semantics.

Run `cargo test -p engine_runtime --test it --locked -- background_regions::` and
`node scripts/check-background-regions.mjs NEW_OUTPUT`. The tiny shared fixture
compares exact native/Wasm snapshots and saves, including pending cadence,
loaded revision guards, pause, cancellation, archived re-entry and layer changes.
It creates no game project and reuses SDK caches. See [worlds](../architecture/worlds.md).
