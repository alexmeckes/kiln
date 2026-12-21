# Streamed 2D geometry

`engine.chunked_level_map@1` owns a larger semantic map and creates only its
resident render/collision chunks. Inline `chunks` remain in memory. Optional `chunk_assets` entries page immutable
semantic cell payloads on demand, with a bounded resident cache and terrain halo.

The source uses the ordinary Tileset (named tiles, terrain rules, collision,
frame animations), `chunk_size:[columns,rows]`, `cell_size`, and `chunks` mapping
canonical signed `"column,row"` keys to complete row-major arrays of tile names
or null. Columns advance +X and rows -Y from `origin`. Negative coordinates use
Euclidean division. An owner needs an unparented identity Transform and must not
also be physical, a LevelMap or Tilemap. Place it with `origin`, not its transform.

Limits are 128 chunks per source, dimensions 1–32, four sources and 131072 authored
inline/cached cells per scene. Each source manifest is at most 4 MiB. Coordinates are -32768..32767 and
all projected geometry must remain within the supported world bounds. At most
16 chunks per source and 16384 cells in total may be resident. The shared atlas
is a declared asset dependency even when no chunk using it is loaded.

`initial_center`, `load_radius:0..1`, `keep_radius:load_radius..4` and
`max_resident` specify residency. The budget must fit the full load square.
All existing chunks in load range enter first; previously loaded chunks in keep
range fill remaining slots by distance then coordinate. Missing source chunks
are gaps. `focus` is an optional explicit entity UUID whose previous solved world
position chooses the center. Otherwise `request_chunk_center(world,owner,coord)`
queues the next center. Choose a halo and cell size large enough for the actor's
per-tick travel; this system does not stop an actor at an unloaded boundary.

## Ownership, animation and saves

Generated `engine.level_chunk@1` children derive stable UUIDs from the current
owner UUID and coordinate, after layer/prefab reference remapping. They belong
exclusively to the source: do not add gameplay components or children. Keep game
entities on independent anchors. Layer removal retires the generated children;
ordinary layer reload initializes from source unless layer retention is enabled;
layer and whole-world archives retain saved residency and verified page caches. Retained chunks keep solver identity on a no-op reconcile.

Terrain masks read inline cells plus verified neighboring pages, including
neighbors whose geometry is not resident. Missing declared page data is never empty terrain.
Collision is projected separately for each resident chunk before physics runs.
Swept capsules can cross fixed collision seams. One-way drop identities remain
per chunk/run: dropping through one does not suppress a neighboring chunk's run.

All chunks share one saved integer animation clock. Presentation substitutes
frames once after terrain resolution; generated Tilemap frames remain the base
projection. Retirement/reload retains the owner's clock; dormant archives freeze
it. `ChunkStreamState` saves source hash, pending/sample center, prior and selected
residency, and animation clock. Restore replays selection and validates exact
owned projections. Direct source/projection drift is rejected. Use
`restart_chunked_level_map` explicitly to replace a source and reset its state;
wrap it in `Engine::edited_candidate` to keep the live world on rejection.

## Agent authoring

`engine tiles --project ROOT --request REQUEST.json` accepts `chunk_inspect`
with `scene`, `map` and optional `center`; `chunk_prepare` also requires complete
`candidate`, original `document_revision` and `validation_catalog`.
The same request works over HTTP and MCP. Preparation validates the complete
source and selected application without startup. It returns guarded source-only
operations plus a detached visual preview. Persist those operations with their
original guards through apply/transact. Never persist generated chunks, preview
entities or runtime selection state. Source observations and preview do not move
the live focus or advance an animation clock.

## Verification

Feature tests cover cross-border masks, signed coordinates, capacity/hysteresis,
source drift, collisions, animation and saved selection. Physics tests cross
multiple seams with both plugin orders. Runtime layer tests cover remapped focus,
saves, retirement and reload. CLI tests cover detached preparation, HTTP equality
and stale guards. `node scripts/check-chunked-tiles.mjs NEW_DIRECTORY` reuses the
SDK's native and release-Wasm cache and compares full snapshots/catalog/solver
checkpoints and continuation exactly. It is not a GPU rendering test.


## On-demand source pages

The native desktop player also delivers these pages through a bounded worker
pool. It admits the original complete runtime plan before resuming ticks, retaining
the old drawable scene until geometry and device assets are ready. See
[native page loading](../architecture/resource-loading.md#native-terrain-and-tile-pages) for
cancellation, save handling and the mixed terrain/tile fixture. Tile page bytes
remain immutable; runtime terrain deformation is a separate saved contract.

A source can add `chunk_assets: {"0,0":"SHA256", "1,0":"SHA256"}`. Coordinates
must be disjoint from inline `chunks`; the combined manifest has at most 128
entries. Import each UTF-8 JSON payload as an ordinary immutable asset:

```json
{"format":"engine-tile-chunk","version":1,"size":[2,2],"cells":["ground",null,"ground","ground"]}
```

Payloads are at most 64 KiB with a 1–32 cell rectangle. Their dimensions must match
the source, and names must belong to its tileset. The `tile_chunk` dependency kind
and `.tile` storage extension are shared by validation, discovery and export.
Every manifest page ships in exports, including currently dormant pages. Guarded
`chunk_prepare`/`chunk_inspect` resolve the selected preview and its terrain halo
without writing runtime caches into the authored source.

`needs_chunk_pages(world)` is the inexpensive host preflight.
`chunk_page_plan(engine)` returns the observed world hash and complete selected
owners, centers, previous residency and required hashes. Its [direct digest](../history/runtime-validation-work.md#replay-digests)
covers the same complete state as the snapshot, including unrelated changes.
Supply exactly that asset set to `prepare_chunk_pages(engine, plan, pages)`.
It returns a separate engine after hash, tileset, scene and physics membership validation. Original raw
UTF-8 bytes are retained so whitespace cannot silently change content identity.
Stale plans require reconsideration, not substitution of a newer guard.

Each selection requires neighboring manifest pages within one chunk in both axes
for terrain seams. The cache retains exactly this set and evicts superseded pages
only with successful admission. At most 4 MiB of source bytes may be cached across
the scene; source/cached cell and resident geometry limits still apply. A save
includes verified cached bytes, exact selection and pending requested center, so
restoring resident geometry requires no network fetch. Later travel can request
new pages normally.

The standalone player and Studio freeze fixed stepping at a pending source-page
boundary, fetch bounded payloads, validate a separate candidate, prepare its GPU
resources and draw it before publication. A failed or cancelled fetch keeps the
complete old geometry. Native scenarios and progress verification use the same
Rust preparation at input boundaries. Custom hosts and direct Engine users must
perform this preflight themselves: the chunk system preserves prior geometry if
data is missing, but cannot prevent a game callback from moving an actor outside
resident collision. Source I/O and wall-clock completion never run inside a
simulation system.

`cargo test -p engine_features --test it --locked -- paged_tiles::` and CLI `tiles` cover
incomplete/corrupt/stale deliveries, halo frames, eviction/reload and source-only
preparation. `scripts/check-paged-tiles.mjs NEW_DIRECTORY` compares exact complete
native/Wasm checkpoints. `scripts/check-paged-tiles-browser.mjs --output NEW_DIRECTORY`
checks failed fetching, owner guards, GPU admission and cached save continuation
on WebGPU and WebGL2. Both reuse SDK builds; neither creates a game project.
