# Agent authoring for 2D navigation

Use `engine navigation2d --project ROOT --request REQUEST.json`, MCP
`engine_navigation2d`, or `POST /api/navigation2d`. All three call
`Project::navigation2d` and return the same structured result. Discover its full
request schema with `engine schema` (`navigation2d_schema`), or send this request
to `engine discover --project ROOT --request REQUEST.json`:

```json
{"operation":"get","kind":"operation","name":"navigation2d"}
```

The selected application must already be current; these operations never compile,
run startup, step physics, or modify an authored file.

The [routing guide](../reference/navigation2d.md) defines the world frame, clearance and query
limits. The [follower guide](../reference/navigation2d-following.md) defines physical movement
and behavior commands. Routing observes the authored grid and explicit exclusions.
It does not derive an obstacle map from colliders, sprites, tactical occupants or
live game state.

## Observe and prepare

First inspect the destination scene. Choose an existing entity by its stable UUID
and preserve its `document_revision` and `validation_catalog`. A `prepare` request
contains the complete proposed GridMap and world frame:

```json
{
  "action": "prepare",
  "scene": "scenes/main.scene.json",
  "grid": "97000000-0000-4000-8000-000000000001",
  "document_revision": "ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog": "ORIGINAL_VALIDATION_CATALOG",
  "candidate": {
    "map": {"width": 3, "height": 3, "costs": [1,1,1,1,0,1,1,1,1]},
    "frame": {"origin": [0,0], "cell_size": [1,1]}
  },
  "query": {
    "start": [0.5,0.5],
    "goal": [2.5,2.5],
    "profile": {"radius": 0.2, "skin_width": 0.02},
    "excluded_cells": [],
    "max_cost": 100
  }
}
```

`query` is optional. The response contains the original scene guards, exact
`candidate_components`, canonical `operations`, and the candidate route when
requested. Admission validates the complete selected-application scene, including
existing grid occupants and followers, plus scene byte capacity and asset
dependencies. It preserves unrelated entity components. An unchanged candidate
returns an empty operation list.

Persist those exact operations through `engine apply` using the returned
`document_id`, original `document_revision` and original `validation_catalog`.
Preparation itself is read-only. Reuse the same apply request ID and payload after
an uncertain result; a confirmed conflict requires reconsidering the edit against
a new observation. Never substitute refreshed guards into an old proposal. Ordinary
apply receipts and undo cover the published grid/frame edit.

## Inspect and route an existing grid

`inspect` requires `scene`, `grid`, `profile` and optional `excluded_cells`. It
returns the observed source, original guards and bounded clearance inspection,
including eligible cells and source/preparation hashes. It observes the latest
authored document without a caller-supplied guard.

`route` requires `scene`, `grid`, both original guards and `query` with the same
shape shown above. This pins the route to the source you inspected. Source hashes
identify geometry and weights; preparation hashes additionally identify profile
and exclusions. They do not replace publication guards.

Read `route.status`, not only transport `ok`. A valid query can return
`start_blocked`, `goal_blocked`, `unreachable` or `route_limit` without a route.
`found` certifies conservative static-grid clearance only. A physical follower
derives its own profile from the composed circle radius and motor skin, and reports
actual obstruction through completed movement receipts.

## Checks

```sh
cargo test -p engine_cli --test it --locked -- navigation2d:: discovery::
cargo test -p engine_runtime --test it --locked -- scene_layers_navigation2d::
python3 scripts/check-navigation2d-project.py --keep --output NEW_DIRECTORY
```

The public operation tests compare Project, CLI, HTTP and MCP responses; cover
original guards, invalid source, selected-application policy, no startup, retry,
undo, no-op edits and existing occupant references. World tests cover dormant
layers, remapped live references, ownership cleanup, persistent closed groups and
saved continuation. These tests do not establish browser or GPU behavior.

The independent-project helper requires a fresh native CLI and the pinned
Rust/Wasm/bindgen toolchain plus Node. It creates and builds a fresh scaffolded game,
then authors the grid, physical actor, wall and movement behavior through public
guarded operations. It compares complete native/Wasm snapshots and active-route
saved continuation without editing the game's Rust code. Its fresh output directory
retains all requests and evidence; `--keep` also retains the successful private
project. Failed projects are always retained for diagnosis.
