# Prefab composition

Prefabs can contain nested instances, inherit one base source, and expose named
typed parameters. Resolution produces ordinary engine entities with one owning
instance anchor. These authoring features work with registered game components;
they do not introduce game rules or a second runtime scene graph.

## Using prefabs in a focused game

Install `engine_features::PrefabTypesPlugin` on the game builder to register
instance links, composition links and their anchor checks. Install the component
owners that the template uses on the same builder before resolving and expanding
the source. For example, a nested part that uses authored transform clips needs
`PrefabTypesPlugin` and `AnimationPlugin`. Prefab metadata adds no tick system.
The full `FeaturesTypesPlugin` and `FeaturesPlugin` already include both links.

The existing composition fixture checks stable nested identities, anchor ownership
and save continuation across native and Wasm. Run
`node crates/engine_features/examples/verify_prefab_composition.mjs`.

## Sources, identities and precedence

A flat `.prefab.json` document keeps its existing format, semantic revision and
expansion UUIDs. A composed source adds an optional `composition` object:

```json
{
  "schema_version": 1,
  "id": "e6000000-0000-4000-8000-000000000003",
  "label": "Room variant",
  "entities": {},
  "composition": {
    "base": {
      "path": "prefabs/room.prefab.json",
      "revision": "<observed semantic source revision>"
    },
    "nested": [],
    "overrides": [],
    "parameters": {}
  }
}
```

The revision placeholder above must be replaced with the actual 64-character
lowercase SHA256 returned by inspection. Each dependency carries both a normalized
project-relative path and a semantic source revision. Sources never follow a
changed live dependency automatically. Resolution uses the pinned version from
the live document or verified source history. A closure cannot select two
different revisions of one path, and dependency cycles are rejected.

`entities` adds local entities to the inherited content. Colliding identities are
rejected; use explicit overrides to alter inherited fields. Each `nested` entry
has a stable local UUID `id`, a pinned `source`, optional `parent` and `transform`,
named `parameters`, and explicit `overrides`. Slot UUIDs determine flattened local
identities, so changing slot order or display labels does not rename generated
entities. The outer instance UUID then determines final scene UUIDs through the
existing expansion algorithm. Nested anchors have transforms but no independent
prefab ownership metadata. Preserve all three identities: original source-local
UUID, flattened local UUID, and expanded scene UUID.

Resolution applies inherited content and nested placements, then variant
overrides, parameter defaults/arguments, and finally explicit instance overrides.
Nested arguments belong to that slot's child source. An outer parameter may bind
an explicitly identified flattened field. Variants inherit parameter contracts;
redeclaring a name replaces its complete contract. There is no expression language,
implicit parameter forwarding or multiple inheritance.

## Typed parameters and provenance

For example, a source containing the referenced shape can expose its color:

```json
{
  "tint": {
    "kind": "vec3",
    "default": [0.8, 0.4, 0.2],
    "minimum": 0,
    "maximum": 1,
    "bindings": [{
      "entity": "e6000000-0000-4000-8000-000000000002",
      "component": "engine.shape@1",
      "path": "/color"
    }]
  }
}
```

This is the value of `composition.parameters`. Supported kinds are `boolean`,
`number`, `integer`, `string`, `vec2`, `vec3` and `vec4`. Bounds apply to numbers or
each vector element; optional `choices` use canonical numeric equality. Integer
arguments accept integral JSON numbers within the exact transport range and write
integer values to typed fields. Bindings address existing fields, must match the
declared kind, and cannot overlap. The selected application's component validators
still determine whether the complete resulting scene is valid.

The anchor's `engine.prefab_composition@1` stores the pinned source closure,
explicit named arguments and explicit overrides. `engine.prefab_instance@1`
retains the flattened entity map and effective override writes. Rebase regenerates
parameter writes using the new contract, so moving a binding does not replay a
stale property path. Untracked edits, removed argument names, invalid values and
stale explicit override targets cause a conflict. `set_parameters` replaces the
complete argument map; omitted names use defaults. Explicit overrides retain final
precedence over parameter writes.

`inspect` returns bounded field provenance: escaped JSON pointers, original local
entity IDs, nested slot paths, source revisions, parameter names, override indices
and the stages that produced each value. Removed fields retain their explanation.
Instance inspection also returns the expanded entity map and scene document
revision. Provenance describes the reproducible authored expansion, not arbitrary
runtime mutations. Project entity queries expose resolved composed content with
`ownership.projection = "resolved_prefab"`; inherited rows are not direct editing
paths into the root source. Use provenance to choose the owning source or an
explicit override.

## Agent workflow

CLI `engine prefab OP --project ROOT --request REQUEST.json`, MCP
`engine_prefab_OP`, and HTTP `POST /api/prefabs/OP` share `Project::prefab_operation`.
Discover their current request schema before authoring.

1. `inspect` with `source` returns contracts, dependencies, provenance and an
   `observation` containing the validation catalog, semantic source revision and
   exact file-byte read guards. For a new source or proposed dependency change,
   include `candidate` so inspection observes its complete closure and the
   destination's existence or absence. Its `candidate_revision` binds subsequent
   pages and source preparation to the same candidate. For an existing instance,
   also supply `scene` and `instance_id`; this captures both old and new dependency
   closures when a rebase removes or replaces dependencies.
2. `prepare` with `action: "source" | "instantiate" | "rebase" |
   "set_parameters"` consumes the original observation. Scene actions additionally
   require the observed `document_revision`; instantiate takes `instance`, while
   rebase/parameter updates take `instance_id`. Source preparation takes
   `candidate`; parameterized actions take `parameters`.
3. Review the returned `candidate_scene` and `publication`. `preview` accepts the
   same request and returns the same read-only descriptor. Neither operation
   compiles, runs game startup or establishes GPU correctness: both explicitly
   report `executed: false` and `gpu_verified: false`. The existing browser scene
   host can render the candidate independently.
4. Add one fresh `request_id` to the exact returned publication arguments and
   invoke the returned operation. Keep that ID and payload for uncertain retries.
   A confirmed conflict requires a new observation and a reconsidered edit;
   never substitute newer guards blindly.

Provenance pages contain 1–128 fields (`limit`, default 64). Continue using
`page.next_after` as `after` with the original observation. Instance pages also
require the original scene `document_revision`. `field` selects one exact escaped
pointer. Each row includes an effective value and canonical hash; values over
4 KiB and histories beyond the last 64 origins report truncation. Pages also have
a 256 KiB row budget. Read-only operations refuse pending project-transaction
recovery rather than changing disk; they do not scan the separate prefab-operation
journal for every historical request.
Legacy direct writes remain supported; prepared writes add complete source guards
to the existing scene/source revision and durable retry contracts.

## Deliberate propagation

Source publication and scene propagation are separate guarded decisions. First
publish the intended dependency pins in each parent/variant source. Then use
[tested prefab rollouts](../guides/prefab-changes.md) to evaluate and publish affected scene
instances together. Selecting a changed child finds instances whose current or
recorded source closure includes it. If the parent still pins the old child, the
report explicitly says `pinned_dependencies_unchanged`; it does not silently
upgrade the dependency. Complete candidate scenes validate after all instance
replacements, so mutually dependent roots are admitted as a group.

Source semantic hashes include pins and parameter contracts even if their final
values happen to match. Exact document-byte guards remain distinct. Source
archives live in `.engine/prefabs/sources/`; flattened expansion baselines retain
the existing `.engine/prefabs/` namespace. Archives are immutable, bounded and
hash-verified. Missing live sources resolved from history contribute absence
guards; recreating a path invalidates the original observation. Transactions and
rollouts guard all consumed live paths, including unchanged dependencies.

## Bounds and verification

Each source is at most 8 MiB; a closure has at most 64 paths, depth 16 and 32 MiB
of serialized sources. Shared project resolution limits unique source/archive
reads to 64 MiB. Sources allow 64 nested slots, 64 parameters and 256 effective
bindings; final expansion retains the existing 4,096-entity limit including its
anchor. Provenance has at most 65,536 fields and 262,144 origin entries. Strings and argument payloads are
bounded, and the ordinary component, scene and asset limits still apply.

Focused checks are the feature `prefab_composition` tests, CLI
`prefab_composition`, `prefab_composition_graph` and `prefab_changes` tests, and
`node crates/engine_features/examples/verify_prefab_composition.mjs`. The browser
fixture and recorded evidence are described in [the script guide](../../scripts/README.md)
and [acceptance record](../evidence/prefab-composition-acceptance.json).

This milestone does not add a visual variant editor, automatic dependency
repinning, atomic source-and-scene rollout, runtime prefab streaming or arbitrary
scripted parameter expressions.

## UI subtree capture

The existing `engine prefab capture` / `engine_prefab_capture` / HTTP capture
operation accepts optional `hierarchy: "transform" | "ui"`. Omission preserves
transform-only descendant selection. For UI mode, select one or more entities
with `engine.ui@1`; capture follows both UI parent links and transform parent links
until the complete descendant closure is selected. The usual source-size,
reference and full-scene validation bounds still apply.

```json
{
  "path": "prefabs/menu.prefab.json",
  "expected_revision": null,
  "scene": "scenes/main.scene.json",
  "expected_scene_revision": "ORIGINAL_DOCUMENT_REVISION",
  "entity_ids": ["41000000-0000-4000-8000-000000000010"],
  "hierarchy": "ui",
  "template_id": "41000000-0000-4000-8000-000000000099",
  "label": "Reusable menu",
  "request_id": "capture-menu-1"
}
```

An explicitly selected UI root with a parent outside the captured selection is
detached by setting its UI parent to null. Other external entity references reject,
including an included transform descendant whose UI parent remains external.
Internal UI parents and declared references retain template-local IDs and are
remapped by ordinary instantiation/rebase. Capture does not modify the observed
scene or preserve a detached root's device-specific pixel position.

Keep the original scene revision and source revision guards. Retrying an uncertain
capture uses the identical request ID and payload, including hierarchy selection;
a changed scene requires reconsidering the capture rather than refreshing its
guard blindly. The complete observed graph is validated before hierarchy traversal.

See the [combined intrinsic UI acceptance record](../evidence/ui-intrinsic-acceptance.json)
for public capture/instantiate retries and native/Wasm/browser layout checks.

## Checking prefab identity costs

Run `cargo run --locked -p engine_features --example prefab_identity_allocations`
to count native allocations for validating Workshop prefab links and deriving
their entity IDs. The check compares every derived ID with its authored mapping.
