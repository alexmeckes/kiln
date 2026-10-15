# Static mesh simplification and streamed detail

`engine character --project ROOT --request REQUEST.json` accepts the read-only
`operation: "simplify_mesh"` with `asset_id`, source `node` and `primitive`, and
`options: {target_triangles, max_error}`. It returns an immutable GLB hash,
`glb_hex` and a constraint receipt. Import those bytes with the ordinary asset
operation, then publish mesh/LOD components through the destination's original
scene and catalog guards. Preparation does not import bytes, edit the source,
run startup or silently refresh observations.

The deterministic endpoint-collapse algorithm selects short edges, checks the
manifold link condition and rejects flipped/degenerate faces. Open borders and
split attribute seams stay fixed. Surviving source vertex attributes and embedded
material/image data are preserved. Geometry is compacted into one selected
primitive; the output node is zero. The GLB node carries the original composed
source frame. Selecting `node_index: 0` uses mesh-local vertices, as usual; a
whole-asset mesh uses the GLB node frame. Do not mix these frames when replacing an
existing mesh. The complete output is parsed again before returning it.

Limits: 4096 source vertices and triangles, 2048 collapses, eight million tested
faces, target1..source triangle count, and `max_error`0..1000 mesh-local metres.
The error bound measures source-vertex displacement to the retained endpoint;
it is not a screen-space or surface Hausdorff bound. Source skinning, morphs and
animation are rejected. Output requiring more than2MiB of GLB bytes is rejected
by the public preparation response budget. `target_reached` and
`work_limit_reached` explain partial reductions; a requested ratio is never
reported as achieved merely because the algorithm stopped. This is a bounded
static simplifier, not animated-mesh reduction or topology repair.

## Authored levels

`engine.mesh_lod@1` has two to four `levels`, ordered near to far. Each level names
an immutable `asset`, optional source `node_index`, and increasing `min_distance`;
the first distance is zero, and the maximum is1000000. `transition` defaults to0
and can be0..0.5. The owner's ordinary `engine.mesh@1` must exactly equal the last,
coarsest level. That base is always retained and loaded through normal candidate
admission. Mesh LOD cannot share skin/morph, shape, terrain or `engine.lod@1`
ownership. Imported and authored materials must be opaque or masked.

All levels, including dormant detail, are typed asset dependencies and validate
at authoring/export. Each is a static GLB no larger than32MiB, with the selected
node present. Different levels must share the intended local coordinate frame;
the engine never normalizes bounds or changes collision to fit a representation.

Camera distance is measured to the composed owner origin. An exact threshold
belongs to the farther level. During the last authored fraction of an interval,
two available neighboring levels use complementary4x4 screen dithering in color
and shadow passes. Geometry remains static; this is not vertex geomorphing.
Picking intersects the dominant resident representation and returns the original
entity UUID. Render receipts expose each selected asset and dither fraction.

## Background residency

The player and Studio request desired detail separately from required scene
assets. The current resident representation remains drawable, and simulation
continues while detail loads. At most one batch per renderer requests16 assets
and32MiB encoded bytes; normal decoded/GPU cache limits still apply. The host
checks immutable hashes and owner generation before import. Stale work stops;
failed requests retain the resident fallback, report an error, and do not retry
the same desired set every animation frame. A changed request can try again.

Cache retention keeps the base, current desired/transition levels and resident
fallback across all active hosts. Unneeded detail is evicted as distance changes.
Prepared scene admission remains separate; background work cannot replace or
step simulation. `meshStreamingStatus(renderer)` reports loading/failure state.
Renderer observations and device timing do not enter saves. Network private views validate the base and every optional level against the
reviewed public asset allowlist. `loadNetworkViewAssets` and
`updateNetworkViewMeshStreaming` reuse these budgets through authenticated,
hash-verified delivery. Optional downloads do not block network input/lease polling;
travel/disconnection supersedes old presentation admission.

## Checks

Focused targets: assets `simplify`, model `mesh_lod`, CLI `mesh_lod`, renderer
shader tests and release-Wasm Clippy. `node scripts/check-mesh-lod.mjs NEW_OUTPUT`
compares complete generated GLB bytes and receipts on native and Wasm using SDK
caches. It creates no game. `check-mesh-streaming-host.mjs` tests nonblocking loads,
deduplication, cancellation, hash failures and backoff.

After matching native/Web builds and generating
`PROOF`, serve `python3 scripts/serve-render-capabilities.py --port 4197 --mesh-lod-data PROOF/native.json`.
`/mesh-lod.html?backend=webgpu` and `?backend=webgl` check fallback during delayed
loading, finer detail admission, complementary transitions, geometric picking,
eviction and unchanged simulation state. Retain actual reports/screenshots;
shader translation alone does not establish GPU execution.
