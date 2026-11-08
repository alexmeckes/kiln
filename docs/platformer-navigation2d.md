# Explicit platformer routes and moving carriers

`PhysicsPlatformerNavigation2dPlugin` connects a bounded authored graph to the
existing swept capsule and [platform carry](platforms2d.md). Install it after
`Physics2dPlugin`. The bundled runtime selects it from the complete world bundle,
including dormant layers. It is separate from top-down grid following and 3D
navigation. No game-specific movement or lift path lives in this plugin.

## Graph and authoring

An `engine.platformer_graph2d@1` component contains:

- `supports`: 1–128 unique entity UUIDs, the explicit live binding table. Prefab
  expansion and world-layer namespacing remap these UUIDs, preserving indices.
- `nodes`: 1–128 canonical UUID keys, each `{support: index, x: local_offset}`.
  With no `tile_cell`, nodes sit on the top of an upright **fixed** box with
  `engine.character_platform2d@1`. The offset is multiplied by composed X scale.
  Admission checks the actual actor's radius plus skin fits at every station.
- `links`: at most 256 canonical UUID keys. Each has `from`, `to`, `kind`
  (`walk`, `jump`, `drop`, `ride`), `carrier` (support index for rides, otherwise
  null), `enabled`, positive integer `cost` (1–1,000,000), `timeout_ticks`
  (1–3,600), and declared `radius`/`height` clearance.

Walking links stay on one support face. Jump/drop links declare an unobstructed flight;
physical sweeps still determine what actually happens. Ride links join two fixed
stations via a separate translating, opt-in box carrier. A carrier can move
horizontally, vertically or diagonally; its velocity/path/dwell policy belongs to
the game. It must dock long enough to board and leave. Explicit tile-run stations and opt-in rotating carriers are described in [navigation expansion](navigation-expansion.md). Curved surfaces remain unsupported. Generated jump preparation is described below;3D carrier traversal uses the separate [3D navigation contract](navigation.md#physical3d-carriers).

Put `engine.platformer_agent2d@1` on an existing upright capsule controller/motor:

```json
{
  "graph": "e4000000-0000-4000-8000-000000000005",
  "goal": "e4000000-0000-4000-8000-000000000007",
  "speed": 4,
  "enabled": true
}
```

Speed is 0.01–100 m/s and cannot exceed the controller's limit. Goal is a graph
node UUID or null. Up to 16 graphs and 16 followers are admitted per composed
scene. The graph does not move with its owner: stations resolve explicit physical
support frames. Nodes and links have graph-local identities, distinct from the
support entity UUIDs.

Use ordinary guarded scene operations to create/edit the graph and its complete
support group. Read-only public inspection uses `engine navigation2d --project
ROOT --request REQUEST.json`, MCP `engine_navigation2d`, or HTTP
`POST /api/navigation2d`:

```json
{
  "action": "platformer_inspect",
  "scene": "scenes/main.scene.json",
  "graph": "e4000000-0000-4000-8000-000000000005"
}
```

`platformer_route` additionally takes the original `document_revision` and
`validation_catalog`, node `start`/`goal`, and physical `radius`/`height` including
skin. It returns `found` with ordered link IDs (empty for the same node), or
`disconnected`. It never runs startup, observes live carrier positions, compiles
an application or publishes an edit. A found graph route does not certify a
successful jump or landing. `route_platformer2d` exposes the same bounded Rust
query. Positive integer costs and stable UUID ordering fix equal-cost choices.
Disabled links and insufficient declared envelopes are excluded.

## Execution and control

Game controls and carrier velocity writes run before `platformer2d.follow`.
The engine selects the nearest station on the currently observed support, plans
a route, and approaches each link entry. Jumps use the controller's actual
speed/gravity capabilities and issue one jump request. Drops use the existing
one-way drop request, or walk beyond a solid ledge. Landing requires grounded
support at the declared exit; a missed landing blocks the route.

Ride phases are explicit: wait for a level adjacent dock, board, confirm carrier
support, ride using physics carry, leave at the destination dock, then confirm
station support. Navigation submits only horizontal motor velocity and consumed
jump/drop requests. It never changes a body transform, integrates gravity or
adds carrier displacement a second time. Blocked carry stops navigation with an
inspectable reason; prescribed carrier motion remains game policy.

`move_platformer2d_to(world, actor, Some(node))` issues a fresh request revision,
including same-goal retries. Passing `None` cancels and clears pending intent.
Disabling retains ownership. `release_platformer2d` removes follower/state and
clears controls before another system takes manual control. The serialized
ownership ledger catches raw component removal before physics; zero-time
reconciliation clears the old owner's controls. Removing only runtime state is
an error. Changes to graph, policy or capsule/controller profile replan from
current support; they cannot magically preserve a flight after its source changes.

Physics validates the submitted policy, sampled geometry and command immediately
before solver reconciliation. Conflicting writes between follow and physics fault
the trusted runtime. `platformer2d.complete` captures the complete resulting motor,
including support, requested/applied carry and obstruction. The state exposes route,
phase, elapsed link ticks, request revisions and typed failure reasons. Timeouts,
failed flight capability, missed landings, lost carriers and blocked carry stop
future movement until a new request or source/policy change. Final same-support
approach has a 900-tick budget. Closures are explicit link edits; arbitrary physical
colliders do not silently rewrite the route graph.

## Saves and verification

The checkpoint retains a bounded pre-step frame, controller, motor, graph, route
cursor, command and completed motor outcome. Restore replays the deterministic
route decision and compares physical outputs, preserving pending requests and
midair/boarding/riding phases. Historical bindings in this observation remain
provenance; only the authored graph's binding table and the agent's graph are live
entity references. Complete base-scene dormancy rebases absolute sample/admission
clocks while freezing route-local elapsed ticks. No-op reconciliation does not
advance a phase or synthesize a completion.

```sh
cargo test -p engine_physics2d --test it --locked -- platformer_navigation:: platforms::
cargo test -p engine_cli --test it --locked -- navigation2d::
node scripts/check-platformer-navigation.mjs test-results/platformer-acceptance
```

The last command requires a fresh output directory and 12 GiB free. It reuses the
SDK's native and release-Wasm caches, comparing complete catalog, snapshots and
solver checkpoints for walking, jumping, one-way dropping, an elevator and a
horizontal ferry, including exact mid-traversal save continuation. It is an
engine-only fixture and makes no rendering, universal path completeness or crowd
throughput claim. Native tests additionally cover closures/reopening, cancellation,
release, source admission, timeouts, obstructed carry, conflicting writers and
rejected saved decisions.

## Automatic source preparation

`prepare_platformer2d(scene, recipe)` and the shared public
`platformer_prepare` action discover marked fixed boxes and exposed tile faces and return a
complete graph candidate. The public request adds the original scene/catalog
guards and existing destination graph entity:

```json
{
  "action": "platformer_prepare",
  "scene": "scenes/main.scene.json",
  "graph": "GRAPH_UUID",
  "document_revision": "OBSERVED_REVISION",
  "validation_catalog": "OBSERVED_CATALOG",
  "recipe": {"actor": "CAPSULE_UUID", "speed": 4, "max_flight_ticks": 180}
}
```

The selected capsule supplies composed radius/height, skin and controller
capabilities. Each support gets center and inset edge stations with stable IDs.
Preparation creates walking links and directed jump/one-way-drop candidates.
It bounds each discrete trajectory by the capsule's conservative rectangular
envelope and checks all relevant fixed boxes, including unmarked walls/ceilings.
Convex tile polygons use exact capsule sweeps and explicit slope-aware edge stations;
upright rectangular tile runs are also supported. Other static shapes fail explicitly. Moving bodies are
reported separately as runtime obstacles. No game startup or callbacks execute.

Bounds:32 station faces,128 static surfaces,128 moving observations,128 graph
nodes,256 links,1..600 flight ticks and one million sweep checks. The response
includes rejected-link and sweep counts. It does not automatically infer carrier
paths or routes through arbitrary nontile polygonal collision. Tile-run discovery is described in [navigation expansion](navigation-expansion.md).
Physics still determines actual landing and obstruction. Existing graph goals
must reference the new stable station IDs or be cleared explicitly before
preparation; the complete selected-application candidate is validated.

Publish the returned exact operations with the response's original guards.
Preparation writes nothing and never refreshes a stale observation. The engine
fixture executes a generated jump route and restores its midflight continuation
exactly in native and Wasm.
