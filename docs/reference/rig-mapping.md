# Automatic rig correspondence proposals

`engine character` accepts a read-only mapping operation through CLI, HTTP and MCP:

```json
{
  "operation":"map_rig",
  "source_asset_id":"SOURCE_IMPORTED_GLB_SHA256",
  "target_asset_id":"TARGET_IMPORTED_GLB_SHA256",
  "source_skin":0,
  "target_skin":0
}
```

Inspect both assets first and select the intended skin indices explicitly. The
operation never guesses which character in a multi-skin asset you meant. It needs
a current selected application, never builds or runs startup, and refuses pending
transaction recovery. Source geometry is dropped before target decoding. Existing
retarget bounds apply: at most128 nodes per asset and64 distinct joints in each
selected skin, with acyclic depth at most64.

The result has immutable source/target content IDs, selected skins, application
validation catalog, a proposal hash and `proposal` containing:

- `mapping`: one-to-one glTF node indices suitable for the explicit retarget
  request's mapping field. They are not skin palette positions or runtime UUIDs.
- `evidence`: original names and the method for each proposed pair.
- `unresolved`: each omitted source joint, a reason and candidate target indices.
- `unmapped_target` and `review_required:true`.

Matching works in hierarchy frontiers. The nearest selected-joint parent must
already correspond; non-joint helper nodes are traversed when finding that parent.
Root candidates are selected-skin roots. Different joint topology is not silently
collapsed or expanded. First it tries normalized names (last colon namespace,
ASCII case, punctuation removed, optional Mixamo prefix), then a small explicit
role alias table. Left/right words and separated L/R prefixes or suffixes retain
side identity. Aliases cover hip/hips/pelvis, arm/upperarm, forearm/lowerarm,
upleg/upperleg/thigh, leg/lowerleg/calf/shin and toe/toes/toebase.

Unnamed/generated `nodeN`, `boneN` and `jointN` chains may match by identical
rooted child topology. Structural fallback is allowed only when at least one name
is generic; it never overrides two conflicting meaningful names. A candidate must
be unique in both directions across the whole frontier. Duplicate names and
symmetric generic branches are reported as ambiguous, rather than assigned by
node order. Descendants of an unresolved parent report `unmapped_parent`.
Sorting skin palettes differently does not alter the result. These are transparent
heuristics, not learned anatomy, world-space alignment or confidence guarantees.

Review the proposed mapping and all unresolved joints. Correct or add explicit
pairs when needed, using inspected node indices. Pass that reviewed list to the
existing [retarget preparation](retargeting.md), choose a translation policy and
clips explicitly, and inspect playback. Mapping does not choose a scale, move bones,
modify inverse binds, solve axes or transfer animation by itself. The target rig
fragment still publishes through ordinary `engine apply`/`engine transact` using
the destination scene's original revision and validation catalog. Neither the
mapping proposal nor retarget preparation authorizes refreshing those guards.
Source IDs remain immutable; a reimport requires a new reviewed proposal.

The proposal hash covers source IDs, skin selections, complete result and algorithm
version `engine.rig-map-names-structure@1`; keep it as evidence, not as a scene
revision. There is no hidden recipe, cached name assignment or automatic publish.
Partial proposals are useful diagnostics and are never reported as complete maps.

Verification includes alias/side preservation, reversed palette ordering, ambiguous
branches and duplicate names, generic structural chains, blocked parents and
malformed hierarchy tests. Public retargeting tests feed an actual selected-skin
proposal through explicit retarget, guarded apply/retry/conflict and exact checkpoint
continuation. `node scripts/check-rig-mapping.mjs test-results/NEW` compares complete
native/Wasm proposals and transferred animation tracks for a real character with
renamed target nodes. It creates no new game or independent build cache.
