# Tilesets and level maps

`engine.level_map@1` is the authored source for a named rectangular tile map.
The source stores reusable tile definitions and room stamps; `engine tiles prepare`
derives its render tilemap and optional fixed 2D collision together. Agents and
Studio use the same read-only Rust operation. Game code can read the typed
`LevelMap` and its semantic tags without learning atlas frame numbers.

A map uses a top-left local origin: columns advance +X, rows advance -Y. Its
entity's transform positions the complete map. Tile dimensions are local XY
meters. Every nonempty cell refers to a named definition. Definitions select one
frame in a uniform rectangular texture atlas, whether that cell is solid, and
zero or more semantic tags. Tags have no built-in game behavior: a game plugin
may interpret `hazard`, `spawn`, `ground`, or any other authored name.

Definitions may also declare explicit terrain rules. Cells keep their semantic
tile names; the rules select atlas frames from neighboring terrain groups.
Painting, filling and stamps therefore work on the same source grid, while
preparation updates the complete visual/collision projection. There is no second
terrain grid or separate editable array of generated variants.

Optional [animated tiles](animated-tiles.md) add integer-clock frame sequences
after terrain resolution. The authored tilemap keeps its resolved base frames;
sampled frames belong only to presentation. Use guarded `engine tiles` requests
with `action: "preview"` to inspect a private sample without game startup.

## Source and ownership

```json
{
  "tileset": {
    "texture": "CONTENT_ADDRESSED_TEXTURE_SHA256",
    "atlas_columns": 4,
    "atlas_rows": 1,
    "tiles": {
      "ground": { "frame": 0, "solid": true, "tags": ["ground"] },
      "grass": { "frame": 1, "solid": false, "tags": ["walkable"] }
    }
  },
  "size": [4, 2],
  "cell_size": [1, 1],
  "cells": [null, "grass", null, null, "ground", "ground", "ground", "ground"],
  "stamps": {
    "ledge": { "size": [2, 1], "cells": ["ground", "ground"] }
  },
  "layer": 0,
  "tint": [1, 1, 1, 1],
  "filter": "nearest"
}
```

The source and generated components live on the same stable entity UUID:

- `engine.level_map@1`: complete named source, including unused definitions/stamps.
- `engine.tilemap@1`: one atlas frame or null per source cell.
- `engine.tile_collider2d@1`, `engine.rigid_body2d@1`, and
  `engine.collider2d@1`: present only when the map contains a solid cell.

The physics projection is a fixed body, nonsensor box material (friction 0.6,
restitution 0, all membership/filter bits), and occupied-cell compound. Full
rectangles merge into horizontal solid runs; optional cell shapes are described
below. Physics transform authority and
planar hierarchy restrictions still apply. A selected application needs the 2D
physics types/plugin to admit and simulate solid maps. A decorative map without
solids needs only the feature types and core rendering.

Scene validation rejects independent edits to generated components, missing
projection components, or leftover physics components after erasing all solids.
It also runs on runtime snapshots and restores. Change the named source and
regenerate all its derived components in one guarded operation. A map must not
share an entity with a motor, moving physical body, or independently edited
collider. Removing the source component explicitly relinquishes its ownership;
remaining ordinary components follow their ordinary contracts.

Tilesets and stamps are reusable serializable values. A candidate may copy these
values from another observed map or a checked-in game-owned preset. There is no
implicit cross-scene propagation or separate tileset asset loader. Copying a
source under one read set does not guarantee another source remains unchanged;
use a guarded project transaction when that relationship must remain atomic.
The atlas texture is an explicit asset reference even for an empty map.

## Slopes and one-way tile surfaces

A solid definition may add `collision` to replace its full cell with a convex
polygon or to make its top surface one-way for characters:

```json
{
  "ground": {"frame": 0, "solid": true},
  "slope_right": {
    "frame": 1,
    "solid": true,
    "collision": {
      "kind": "polygon",
      "vertices": [[0, -1], [1, -1], [1, 0]]
    }
  },
  "ledge": {
    "frame": 2,
    "solid": true,
    "collision": {"kind": "one_way_top"}
  }
}
```

Polygon coordinates start at the cell's top-left, with X in `0..1` and Y in
`-1..0`. Supply 3–8 strictly convex counterclockwise vertices. Duplicate,
collinear, concave and crossing edges are rejected; the engine never repairs a
polygon or substitutes its convex hull. Edges must be at least 0.001 units both
before and after cell/world scaling, and scaled coordinates must stay within
±1,000 of the cell origin. Positive XY scale and planar rotation place solid
slopes through the normal hierarchy. Definition-level checks include unused
definitions; world-scaled geometry is checked when it appears in the projected
collider.

`collision` requires `solid:true`; absence or null keeps the existing full-cell
behavior. Solid counts continue to count occupied collision cells, including
slopes and one-way cells. Tags and terrain-selected frames remain independent
of collision geometry. Inspection returns each cell's optional `collision`,
and preparation reports changes to an override as `solid_changed` even when
the occupied boolean and visual frame remain unchanged.

One-way cells retain full rectangular geometry for rigid bodies, raycasts and
geometric events. Only the character motor filters their top surfaces. Adjacent
one-way cells in one row merge into one contiguous support/drop surface,
identified by its first `[column,row]` cell. Dropping through that surface does
not disable other rows, separate runs or solid geometry in the same map. A map
containing one-way cells must remain world-upright; separate solid maps can still
rotate. Character support/drop receipts and checkpoint state preserve the map
UUID and run start, as described in [2D platforms](platforms2d.md).

The generated `engine.tile_collider2d@1` preserves its boolean `cells` array and
adds `shapes` only when an occupied cell needs an override. When present,
`shapes` is a complete row-major array of the same length; null means the legacy
full/empty geometry selected by `cells`, and each nonnull entry requires `true`
at that position. Pure full-box maps retain their previous projection. Never
edit `shapes` independently of the named source; use the same guarded prepare
and publication workflow for all geometry changes.

## Terrain rules and automatic frames

A tile definition can add `terrain` with a named `group`, a `cardinal` or `blob`
mode, and a complete mask-to-frame table. For example, this definition requires
an atlas with at least 16 frames:

```json
{
  "frame": 0,
  "solid": true,
  "tags": ["ground"],
  "terrain": {
    "group": "earth",
    "mode": "cardinal",
    "frames": {
      "0": 0, "1": 1, "2": 2, "3": 3,
      "4": 4, "5": 5, "6": 6, "7": 7,
      "8": 8, "9": 9, "10": 10, "11": 11,
      "12": 12, "13": 13, "14": 14, "15": 15
    }
  }
}
```

The example table is an explicit correspondence, not an atlas layout convention.
Use the frame numbers that match the artwork. Multiple masks may deliberately
select the same frame. The existing `frame` remains required and inside the
atlas; it supplies a frame only when `terrain` is absent. A terrain definition
never silently falls back to it when a rule is missing.

A neighbor connects when its tile definition declares exactly the same terrain
`group`. Different semantic tile names and different terrain modes can share a
group. Null cells, positions outside the map and definitions without terrain do
not connect. Tile names, matching images, `solid` flags and tags do not infer a
connection. Each map resolves independently; touching entities do not connect
across map boundaries.

Mask directions are relative to the map's authored rows and columns. North is
the preceding row, east the next column, south the next row and west the
preceding column. The map entity's world transform does not change that order.

| Bit | Neighbor | Mode |
| --- | --- | --- |
| 1 | North | Cardinal and blob |
| 2 | East | Cardinal and blob |
| 4 | South | Cardinal and blob |
| 8 | West | Cardinal and blob |
| 16 | Northeast | Blob |
| 32 | Southeast | Blob |
| 64 | Southwest | Blob |
| 128 | Northwest | Blob |

Cardinal rules require all 16 masks from 0 through 15. Blob rules consider eight
neighbors, but a diagonal bit is admitted only when that diagonal **and both
adjacent cardinal neighbors** connect. Northeast, for example, requires north,
east and northeast to share the group. This produces exactly 47 possible masks;
the table must contain precisely those masks. Missing rules and impossible extra
rules are errors, including in definitions currently unused by the map.

Frame-map keys are canonical unsigned decimal strings: `"1"` is valid, while
`"01"` and `"+1"` are invalid aliases. All selected frames must fit inside the
declared atlas. Terrain groups use the same bounded identifier syntax as tile
names. Resolution is deterministic integer work; it consumes no gameplay RNG
and runs no game callbacks.

Terrain affects presentation only. A cell keeps its source tile's collision and
tags regardless of its selected frame. A grass-edged ground tile therefore stays
solid without duplicating ground definitions for every edge/corner. Define a
separate semantic tile when collision or tags should differ. An ordinary tile
without terrain retains its exact explicit frame; neighboring edits cannot
retile it.

Edits retain their existing meaning: fill follows equal source tile names, and
stamps place source names rather than copying a previously resolved variant.
Transparent null stamp cells still preserve their destination. Painting a cell
can also change the frames of neighboring terrain cells outside the paint or
stamp footprint. The complete candidate projection includes those changes in
the same guarded operation. No recursive propagation or random rule priority
is involved: every frame depends only on the final source grid and definitions.

## Discover, prepare, and persist

CLI `engine tiles --project ROOT --request REQUEST.json`, MCP `engine_tiles`, and
HTTP `POST /api/tiles` share `Project::tiles`. Tool discovery includes `tiles_schema`;
`engine schema` includes the `engine.level_map@1` component contract.

Inspect all authored maps, or add `"map": "ENTITY_UUID"` to select one:

```json
{ "action": "inspect", "scene": "scenes/main.scene.json" }
```

The result includes `document_id`, `document_revision`, `validation_catalog`,
`maps` with source components, and summaries. A summary reports size, occupied
and solid counts, and each tag's complete row-major list of cell coordinates.
Each map also includes complete row-major `resolved_cells`. Each row contains
`cell`, source `tile`, selected `frame`, `solid`, optional `collision` override,
and, for terrain cells, `terrain: {group, mode, mask}`. An empty cell has
`tile: null` and `frame: null`.
These rows explain the projection; they are not a separate source to edit.
An empty inspection is valid for a scene without maps.

Prepare edits against the original observation:

```json
{
  "action": "prepare",
  "scene": "scenes/main.scene.json",
  "map": "ENTITY_UUID",
  "document_revision": "ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog": "ORIGINAL_VALIDATION_CATALOG",
  "edits": [
    { "op": "paint", "cell": [1, 0], "tile": "grass" },
    { "op": "rectangle", "origin": [0, 1], "size": [4, 1], "tile": "ground" },
    { "op": "fill", "cell": [3, 0], "tile": null },
    { "op": "stamp", "origin": [1, 0], "stamp": "ledge", "transparent": true }
  ]
}
```

Operations execute in listed order on a detached copy:

| Operation | Meaning |
| --- | --- |
| `paint` | Replace one cell with a named tile or null. |
| `rectangle` | Replace every cell of a nonempty rectangle. |
| `fill` | Replace the connected four-neighbor region matching the start cell's exact tile name (including null). A same-tile fill is a no-op. |
| `stamp` | Place a named room stamp. By default null stamp cells preserve the destination; `transparent:false` erases them. |

No operation silently clips an out-of-bounds cell or stamp. Errors carry a
structured `diagnostic` with `code`, `path` (for example `/edits/2/cell`), and
`cell` where relevant. A failed preparation neither partially edits the source
nor writes a journal entry. `candidate` may supply a complete replacement
`LevelMap` before the edits. It can initialize a map on an existing transformed
entity or revise its tileset/stamps. Initial ownership is rejected if that entity
already has independent tilemap or 2D physical components; remove or relocate
those explicitly before assigning map ownership. Both original guards are always mandatory.

The prepared result includes:

- `candidate_component`: the source under the `engine.level_map@1` key.
- `candidate_components`: the complete source and render/physics projection.
- `remove_components`: old projection components removed by this candidate.
- `operations`: guarded `component.remove`/`component.add` operations, including
  original document and entity IDs, ready for one existing `engine apply` request.
- `preview.scene`: the complete validated candidate scene, without startup or
  gameplay stepping; Studio renders the map projection from this observation.
- `summary`: candidate counts and semantic cell locations.
- `resolved_cells`: the candidate's complete row-major frame decisions.
- `changes`: a complete coordinate-based comparison of original and candidate
  cells, including changes to neighboring terrain frames outside the edit's
  footprint.

`changes` reports `compared_cells`, `changed_cells`, `source_cells`,
`visual_cells`, `solid_cells` and `resolution_cells`. Its `cells` list contains
only changed coordinates, ordered by row then column. Each entry has `cell`,
`before`, `after`, and boolean `source_changed`, `visual_changed`,
`solid_changed` and `resolution_changed` flags. The before/after values use the
same resolved-cell shape as inspection. A null before/after row means that
coordinate lies outside the corresponding map dimensions; an empty cell inside
the map still has a row.

Source comparison includes the semantic tile name and its complete definition,
including tags and terrain rules. Visual comparison includes the selected frame
and occupied-cell presentation settings, such as texture, atlas dimensions and
cell size. Solid comparison includes collision occupancy, collision override and
solid-cell size.
Resolution comparison includes terrain group, mode and mask. A changed mask
therefore appears even when two rules deliberately share a frame. Definition
changes can mark source cells without changing their selected image or collision.
The coordinate union contains at most 8,192 cells when map dimensions change;
reports are complete and never silently truncated.

Persist every returned operation together with the returned original document
revision and catalog using `engine apply` or `engine transact`. Complete component
replacements use remove followed by add within the same transaction because
`component.set` addresses existing fields. Final-scene validation happens after
the complete operation list. A no-op preparation returns an empty list; there is
nothing to persist. Existing transaction retry, receipts, and undo apply unchanged.
If another edit invalidates a guard, inspect again and reconsider the candidate;
do not substitute a fresh guard into an old candidate automatically.

Preparation requires a current compiled application and never builds, selects,
recovers a pending transaction, writes a scene, or executes startup. Asset
admission, selected registry validation, and normal scene byte limits remain in
force. Source locks are released before preview consumers inspect the result.

## Bounds and verification

Maps allow 1..128 cells per axis, at most 4,096 cells each, and 16 maps/16,384
cells per scene. Atlases allow 1..256 frames per axis and 1..256 named definitions.
Each tile has up to 16 unique tags. Tile/tag/stamp identifiers use 1..64 ASCII
letters, digits, `.`, `_`, or `-`. Cell size is 0.01..100 meters per axis.
Each source contains up to 64 stamps and 16,384 total stamp cells, with each
stamp subject to the same rectangular 4,096-cell limit. Preparation allows
256 edits. Flood fill visits each matching cell at most once.

This contract covers static rectangular tiles, explicit deterministic terrain
autotiling, full-cell solids, convex slope collision, character-only one-way tops
and named room placement. It does not add
inferred terrain rules, automatic atlas slicing, weighted random variants,
cross-map connectivity, tile animation, per-cell
transforms, rotated stamps, one-way rigid-body contacts, concave tile polygons,
moving tile bodies, automatic grid-navigation generation, or background chunks.

```sh
cargo test -p engine_features --test it --locked -- tiles:: terrain::
cargo test -p engine_cli --test it --locked -- tiles::
node scripts/check-terrain-course.mjs NEW_OUTPUT_DIRECTORY
node scripts/check-mechanics-course.mjs NEW_OUTPUT_DIRECTORY
```

Tests exercise paint/fill/stamp composition, exact visual/collision mapping,
semantic queries, empty collision removal, drift rejection, bounds diagnostics,
read-only asset failures and recovery refusal, transport parity, stale guards,
atomic public apply/retry/undo, shape-only projection changes and runtime
checkpoint restoration. Physics tests cover rotated slopes, row-major geometry,
independent one-way runs, dropping and complete solver continuation; see the
[mechanisms course](mechanics2d.md) for its current-build proof route.
Terrain tests independently enumerate all 256 neighbor arrangements, all 47 legal
blob masks, mixed semantic names, manual cells, boundaries and complete rule
validation. The [terrain acceptance record](../evidence/terrain-acceptance.json) retains
guarded authoring, a completed native/Wasm courier replay, checkpoint continuations
and a muted WebGPU browser check. The course proof uses a current Engine Lab
build and keeps its cut preview separate from the authored scene. Its input
driver reads the course resource, transform, motor and animation. At the
airborne and completion captures it compares these reads with a full snapshot
and verifies that native and Wasm agree. Each restored save must then match
60 steps of a fresh replay from startup, including complete checkpoint bytes.

Larger sources can use [streamed chunk geometry](chunked-worlds.md), which keeps terrain neighbors in one semantic source while bounding render/collision residency.
