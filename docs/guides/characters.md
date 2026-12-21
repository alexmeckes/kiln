# Import and animate a character

Character import is a shared native/Wasm contract in `engine_assets`. It reads
self-contained glTF 2.0 GLB files, preserving source node indices, transforms,
skins, materials and named clips. Four weighted influences and up to 64 joints
per skin are supported. Unsupported features return diagnostic codes and JSON
pointers. The original file remains an immutable content-addressed asset.

## Discover, inspect, prepare, apply

Import a source file inside the project with MCP `engine_asset_import` or Studio's
asset import. Discover `engine_character` through MCP tools/list, or its request
schema with `engine schema`. CLI uses `engine character --project ROOT --request
request.json`; HTTP uses `POST /api/character`. All three delegate to `Project`.

Inspect the imported content ID:

```json
{ "operation": "inspect", "asset_id": "SHA256_FROM_IMPORT" }
```

The result includes source nodes, ordered joint palettes and inverse bind
matrices, materials, clip names/durations, deformed rest-pose bounds and import
warnings. Bounds are in source scene coordinates; import does not guess units,
orientation, character height or which clips represent gameplay states.

Prepare an authored fragment using an observed clip name:

```json
{
  "operation": "prepare",
  "asset_id": "SHA256_FROM_IMPORT",
  "root_id": "50000000-0000-4000-8000-000000000001",
  "clips": {
    "idle": { "source": null, "looped": true },
    "run": { "source": "SOURCE_CLIP_NAME", "looped": true }
  },
  "autoplay": "idle"
}
```

Preparation is read-only. Its `entities` map contains an ordinary rig, transform
nodes, joints and mesh/skin bindings. Meshes with morph targets also retain source
weights and the selected fixed-tick weight clips. Node UUIDs depend on the root UUID and source
node index; labels and clip aliases do not change identity. An empty clip selection
imports all source clips. A null source explicitly authors a rest pose; it does
not invent an imported motion. All source nodes become joints named `node_INDEX`,
so original pose tracks can target the same hierarchy.

Inspect the destination scene and its validation catalog. Merge the fragment into
that observed scene, or create its entities in one transaction, then submit
`engine_apply` with the original document revision and catalog. Review collisions
with existing UUIDs before applying. A confirmed conflict requires reconsidering
the edit. Retrying an uncertain apply uses the original request ID and payload.
Preparation has no journal because it performs no mutation.
Preparation checks generic hierarchy rules and selected component validators.
Application-wide rules run against the complete merged scene during apply, so a
game's required player or mission singleton need not be part of the fragment.

Studio instantiates imported skins through the same preparation operation and
guarded transaction. Refreshing the project keeps the imported filename and skin
metadata for each content ID still in the asset library. Removing the file
externally removes its card on the next refresh.

Source transforms are retained. Use the root scale and an
art-only child anchor to fit character height and feet without changing collision.

## Explicit retarget preparation

`operation:"retarget"` transfers selected source clips to an explicitly mapped
target GLB and returns the same complete target fragment shape. It uses immutable
source/target content IDs and source-node → target-node index pairs, with required
translation policy and local rest-relative rotation/scale math. It preserves the
target mesh, skin palette, inverse binds and rest hierarchy. It does not guess
anatomy or compatible axes. See [retargeting](../reference/retargeting.md) for the exact request,
bounds, diagnostics, provenance and guarded apply workflow.

Retargeting requires a fresh selected application and refuses pending project
recovery; it does not compile, select a profile or write authored source. Ordinary
inspect/prepare retain their existing dispatch behavior.

## Runtime contracts

`engine.mesh@1.node_index` selects one source node and keeps vertices local to that
node. Without it, legacy static imports bake their source hierarchy. An
`engine.skin@1` binding supplies the source skin index and ordered joint UUIDs.
Project validation checks the selected source node and complete palette size;
the runtime validates references. Renderer skinning uses
`inverse(mesh_world) * joint_world * inverse_bind` before applying the mesh matrix.
Source glTF node numbers and runtime UUIDs are distinct identities.

Imported LINEAR, STEP and CUBICSPLINE channels are sampled at 60 Hz. The final tick
holds the source endpoint. Exact constant tracks are reduced; nonconstant samples
are preserved. This is deterministic fixed-tick playback, with temporal
resampling rather than arbitrary sub-tick evaluation. Rigs allow 128 nodes and
131,072 keys in total; the scene's 8 MiB limit and 4,096-key per-track limit still apply.
Larger asset inspection can succeed while preparation explains a runtime limit.

`engine.animation_machine@1` maps states to rig clip aliases. Game systems write
explicit `engine.animation_parameters@1` values before `features.animation_machine`.
Transitions use descending priority, then authored order, at most once per tick.
The checkpointed machine state exposes the chosen state, previous state, transition
index, reason and change tick. The rig state separately exposes playback time and
crossfade progress. Missing clip/parameter names are validation errors. Valid but
incorrect mappings can be diagnosed with ordinary state queries and scenarios.

Opt-in follow-camera obstruction requires `PhysicsCameraPlugin` after both physics
and features plugins. Its sphere sweep excludes declared entities and sensors;
resolved distance and hit identity are checkpointed. Inspect the obstruction
state when minimum-distance constraints cannot be met. Game rules remain in the
game crate; camera collision and animation transitions are reusable systems.

## Example and limits

Signal Run uses the licensed Cesium Man asset and its imported locomotion clip.
Idle is a held rest pose; jump and pulse are original poses on the imported
skeleton. Attribution and immutable source provenance accompany the asset in
`examples/action-game/content/character`. Fox provides an independently authored
second skeleton and three clips under `test-assets/characters`.
Projects may provide a UTF-8 `CREDITS.md` (at most 64 KiB); export includes that
explicit file and its payload hash so required asset attribution ships with the game.

Retargeting is explicit local-rest preparation rather than automatic skeleton
matching. [Root motion](../reference/root-motion.md) provides optional translation extraction
for graph playback and a game-owned consumer; it does not automatically move a
physics body. Explicit IK pose modifiers operate after animation; neither feature
infers contact/anatomical constraints. Explicit foot contacts, orientation constraints,
morph target import and independent weight playback are described in
[animation modifiers](../reference/animation-modifiers.md). UV1, occlusion and
`KHR_texture_transform` use the bounded [material contract](../reference/materials-lighting.md);
other glTF extensions remain unsupported. Physics continues to own a separate
character capsule. Test both GPU backends and exact
native/Wasm saves when changing these contracts. See
[the character evaluation protocol](../history/character-agent-evaluation.md) for the prespecified integration/repair tasks;
a parser test or coordinator demonstration is not an agent completion-rate claim.

[Automatic rig mapping](../reference/rig-mapping.md) proposes selected-skin correspondences from names and conservative topology, reports ambiguities and leaves retarget policy/publication explicit.

## Ragdoll collider preparation

`engine character` also exposes `fit_ragdoll` for an existing standalone rig.
It proposes deterministic independent bodies and spherical constraints from rest
bone segments, with explicit radius/mass/tail options. Preparation is read-only;
publish the complete returned operations with the original scene/catalog guards.
See [physical characters](../reference/physical-characters.md) for the request and supported
bounds. This does not infer anatomical limits or fit weighted skin surfaces.
