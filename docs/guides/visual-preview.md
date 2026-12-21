# Live visual tuning

Studio can replace or revert a bounded visual overlay without restarting, stepping
or editing the playtest. Rust projects detached material samples and resolves UI
through the ordinary layout/text solver. The original runtime, scene, checkpoint,
physics, clocks and save identity remain untouched.

Use this for the fast **change → capture → compare** loop after
[restoring an exact debugger frame](debugger.md#direct-agent-handoff-to-an-open-studio),
or while a playtest runs. Running games continue their ordinary ticks; the preview
operation itself is synchronous and does not advance them. This is a development
preview, not asset hot reload or checkpoint migration.

## Discover, replace, revert

```js
await engineStudio.ready;
engineStudio.visualPreviewContract(); // supported fields and bounds
const observed = engineStudio.visualPreview();
const receipt = engineStudio.previewVisuals({
  runtime_generation: observed.runtime_generation,
  preview_revision: observed.preview_revision,
  overrides: {
    ui: {
      '41000000-0000-4000-8000-000000000001': {
        text: 'Try this label',
        color: [1, 0.5, 0.25, 1],
        font_size: 28,
        height: { kind: 'px', value: 88 },
      },
    },
    materials: {
      'YOUR_EXISTING_MATERIAL_ENTITY_UUID': {
        color: [1, 0.125, 0.0625],
        roughness: 0.2,
        emissive: [0.25, 0, 0],
      },
    },
  },
});
// Capture now. The receipt is a submission + DOM update barrier, not GPU completion.
const current = engineStudio.visualPreview();
engineStudio.previewVisuals({
  runtime_generation: current.runtime_generation,
  preview_revision: current.preview_revision,
  overrides: null,
});
```

A request replaces the complete previous overlay. Omitted fields fall back to
current live presentation; they do not retain an earlier override. `null` or an
empty overrides object reverts. Invalid targets/values reject the whole request.
Stale runtime generations or preview revisions reject without changing the prior
view. A failed synchronous UI/draw submission restores the prior overlay and
attempts to redraw it; device loss can still prevent display. No texture, pipeline
or shader admission is needed for these scalar edits.

`visualPreview()` reports `active`, `reason`, the requested `overrides`, the two
guards and `authoring_guard`. `progress().visual_preview` exposes the same report.
The authoring guard is a copy of Studio's observed path/document revision/catalog
at acceptance, not permission to apply those values to arbitrary authored targets.
A debugger frame may contain spawned entities or different source content.

## Supported scope

At most 32 UI/material entries combined and 64 KiB of encoded override JSON.
Unknown fields, including simulation components, asset IDs, transforms and
material programs, are rejected. Values use existing engine bounds.

| Target | Fields | Limits |
| --- | --- | --- |
| Existing `engine.ui@1` | `text`, `color`, `background`, `font_size`, `rect` | Text ≤4096 UTF-8 bytes; colors 0–1; font size 6–256; existing rectangle bounds. Text replacement requires a plain label without binding, localization, typed widget or explicit rich-text spans. |
| Existing `engine.ui_layout@1` on that UI entity | `width`, `height` | Existing typed length bounds and intrinsic sizing requirements; no new component, parent or hierarchy. |
| Existing standard `engine.material@1` on a box, sphere or imported mesh | `color`, `roughness`, `metallic`, `emissive` | Color/roughness/metallic 0–1; emission 0–100. No surface-program, sprite, tile, terrain or decal target; no imported-material inference. |

UI paint overrides take precedence over themed interaction paints. Layout changes
use the same measured text, clipping and flow rules as ordinary UI. They can move
other flow children and change visible hit geometry; action bindings and accepted
widget values are unchanged. Continued user input can therefore have different
results, as it would after any layout adjustment. Use a frozen exact preview for
state-invariant visual comparisons. Particle birth/history and sequence state are
not presentation overrides.

Targets pin entity incarnations. Destruction/recycling makes the overlay inactive
with an explicit reason; a respawned UUID never inherits it. Wasm runtime
replacement, restore, travel and explicit interpolation discontinuity snapping
clear overlays. A save neither contains nor reinstalls one. Playtest recording
rejects active overlays; applying one while recording is rejected by Studio, and
the recorder also stops if a lower-level caller introduces one. Input tapes do
not silently claim to reproduce an unrecorded visual edit.

## Author the chosen result separately

Inspect the authored source **before** the experiment and keep its complete
original document/catalog guards and field values. After choosing the appearance,
use the existing `engine apply` / `engine_apply` / HTTP project operation to publish
explicit `component.set` operations with `expected` values. Use `engine transact`
for a larger read set. A themed color belongs in the appropriate style override;
a bound label belongs in its source binding/localization data, not a copied
runtime text value. There is no automatic "commit everything visible" operation.

Publication and preview are independent decisions. A source conflict requires
reconsidering the edit, not refreshing its guards. Published scene changes retain
the ordinary reload behavior, and an old exact checkpoint is still rejected if
its authored scene no longer matches. Durable progress has its separate contract.

## Ownership and verification

The shared `engine_features::visual_preview::PreparedVisualOverrides` takes
immutable engine observations. It validates UI with the existing Rust solver and
writes only detached renderer entities. `WasmSimulation` owns the transient
prepared overlay; its `set_visual_overrides`, `clear_visual_overrides` and
`visual_overrides_json` methods are lower-level host capabilities. Studio adds
runtime/revision guards, busy/recording checks, rollback and submission receipts.
The native desktop host does not yet expose a visual tuning interface.

```sh
cargo test -p engine_features --test it --locked -- visual_preview:: ui_world_view::
npm run test:host
node scripts/check-visual-preview.mjs \
  --fixture test-results/EXISTING_SCENARIO_FEEDBACK_OUTPUT \
  --output test-results/NEW_VISUAL_PREVIEW_OUTPUT
```

The browser check reuses the existing [UI/VFX iteration fixture](scenario-feedback.md),
adding an explicit standard material to its existing floor through guarded
operations. It requires current matching SDK CLI/Wasm, npm dependencies and
Chromium. It compares complete native/Wasm state and save continuation, changes
UI and material appearance in Studio on WebGPU and WebGL, compares canvas pixels
independently of DOM UI, proves exact revert, tests rejection/replacement, and
publishes a separate guarded text edit only in its disposable fixture. The helper
owns/closes its loopback service and browsers, copies at most 16 MiB of assets,
and creates no game, build cache or export.

[Recorded acceptance](../evidence/visual-preview-acceptance.json) covers both backends and
running/frozen preview. The local synchronous calls took 2.1 ms (WebGPU) and
2.4 ms (WebGL); these individual warm observations exclude capture and GPU
completion. The source fixture and complete state/save comparisons are retained
alongside screenshots and explicit harness corrections.
