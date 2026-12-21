# Complete-scene effects preview

The existing single-emitter and trail previews remain useful for isolated tuning.
The read-only `engine effects` operation also accepts `preview_scene` to compose
collision-aware particles, delayed child emitters, trails, decals, audio cues and
built-in sequence targets in one engine-only scene.

First inspect the scene to obtain its original revision and validation catalog:

```json
{ "action": "inspect", "scene": "scenes/effects.scene.json" }
```

Then use those exact returned guards:

```json
{
  "action": "preview_scene",
  "scene": "scenes/effects.scene.json",
  "ticks": 45,
  "seed": 17,
  "document_revision": "OBSERVED_REVISION",
  "validation_catalog": "OBSERVED_CATALOG"
}
```

Run either request with `engine effects --project ROOT --request REQUEST.json`.
HTTP/MCP use the same project operation. The response includes the complete source,
checkpoint, snapshot, particle/trail presentation and original guards.
Preparation writes no source. Any later publication still needs the original
guarded scene operation; preview success is not permission to refresh stale guards.

The constructor installs only generic features and 2D/3D physics. It never calls
the selected game's factory or startup callbacks. Game components, gameplay
behaviors, recipes and unregistered custom targets are rejected, not stripped.
Use a dedicated engine-only fixture with complete collision receivers and effect
links. The selected application must also validate its authored source/assets.
Bounds are 512 entities and 600 initial ticks, plus normal subsystem capacities.
This is not a live-game sandbox or custom callback preview.

Browser consumers use `WasmSimulation.effects_preview(sceneJson, ticks, seed)`,
then the normal resource admission, camera framing and renderer pipeline setup.
Drawing and inspection do not step the preview. `action_step` explicitly advances
it; ordinary checkpoints restore its exact pending deliveries and sequence clocks.
CLI results say `gpu_verified:false`; visual/device acceptance is separate.
Audio cues are simulated, but an audio-enabled host is required to audition sound.

For a manifest-free engine-only fixture, [guarded scene capture](../guides/scene-capture.md)
turns the same `preview_scene` request into a browser image with player UI and
complete native/Wasm state comparison. No custom capture harness is needed.

## Repeatable combined fixture and cost checks

```sh
python3 scripts/check-ui-vfx.py --output test-results/ui-vfx-new
# Optional budgets on a controlled reference machine:
python3 scripts/check-ui-vfx.py --output test-results/ui-vfx-budget \
  --skip-build --tick-p95-ms 6 --draw-p95-ms 4 --frame-p95-ms 25
```

Choose budgets for the actual device; these example numbers are not universal
engine guarantees. Every selected budget must pass on both WebGPU and WebGL at
both 128 and 512 overlapping particles. Without budgets, the run records timings
and verifies bounded, finite samples but does not claim a frame-rate gate.

The fixture combines actual collision/sub-emission, a sequence-driven trail,
audio cue intent, a decal and soft transparent particles. Complete snapshots and
checkpoints match native/Wasm at four points; eight more ticks compare save
continuation. UI images, themes, shaped text and five widget types are exercised
separately in the same check. No game project or copied Cargo cache is created.

Each backend/density retains 120 measured samples after 30 warmup frames, with
median/p95/max simulation CPU, draw-submission CPU and animation-frame interval.
Overlapping particle density exercises transparency cost; these are not GPU
elapsed times, fragment counts or mobile thermal measurements. Screenshots and
renderer capabilities accompany the raw samples. The fixture's audio cue state
is compared; browser VFX sound is not an audible-output claim.

[Recorded UI/VFX acceptance](../evidence/ui-vfx-acceptance.json) includes measured reference
budgets, the negative budget control, native desktop replay and the shared-host
iOS/Android touch, lifecycle and save regression. The mobile regression uses the
existing Arena fixture; combined VFX performance remains browser evidence.
