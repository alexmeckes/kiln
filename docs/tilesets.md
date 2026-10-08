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
restitution 0, all membership/filter bits), and solid-cell compound. Existing
Rapier2D code merges horizontal solid runs. Physics transform authority and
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

This contract covers static rectangular tiles, full-cell solid collision, and
named room placement. It does not add autotiling, tile animation, per-cell
transforms, rotated stamps, one-way/platform collision, arbitrary polygons,
moving tile bodies, automatic grid-navigation generation, or background chunks.

```sh
cargo test -p engine_features --test tiles --locked
cargo test -p engine_cli --test tiles --locked
```

Tests exercise paint/fill/stamp composition, exact visual/collision mapping,
semantic queries, empty collision removal, drift rejection, bounds diagnostics,
read-only asset failures and recovery refusal, transport parity, stale guards,
atomic public apply/retry/undo, and runtime checkpoint restoration.
