# Authored project queries

`Project::query` finds authored entities and declared asset consumers through the
same bounded inventory used by the asset pipeline. It returns compact pages and
an observation that can guard a later preparation or project transaction. Queries
use the selected application's registry, including custom plugin components and
asset declarations.

| Surface | Invocation |
| --- | --- |
| CLI | `engine query --project ROOT --request REQUEST.json` |
| MCP | `engine_query` with `{"request": {...}}` |
| HTTP | `POST /api/query` with the request as its JSON body |
| Rust | `Project::query(QueryRequest)`; `QueryRequest::from_json` rejects duplicate JSON keys |

Discover `query_schema` through `engine schema` or `engine_schema`, and
`query_limits` through capabilities/project discovery. MCP publishes the same
request schema and marks `engine_query` read-only. The internal application
bridge dispatches `project_query`; transports do not implement selection rules.

A query never compiles or selects a build, runs startup, steps a simulation,
recovers pending transactions or writes authored sources. Cooperative project and
scene locks may create lock metadata. Manifest projects require a current
selected application and fail when it is missing or stale. Legacy projects use
the bundled registry. Application dispatch occurs before project locking;
observation then holds the project guard and refuses pending recovery.

## Select authored entities

```json
{
  "operation": "entities",
  "filter": {
    "paths": ["scenes/main.scene.json"],
    "document_kind": "scene",
    "components": ["engine.transform3d@1", "engine.sprite@1"],
    "predicates": [
      {"path": "/components/engine.sprite@1/texture", "op": "exists"},
      {"path": "/label", "op": "eq", "value": "Beacon"}
    ]
  },
  "fields": ["/label", "/components/engine.transform3d@1/translation"],
  "limit": 25
}
```

`filter` and `fields` are optional. Omitted or empty path/component/predicate
lists impose no restriction of that kind. `paths` contains exact canonical
project-relative authored scene or prefab paths, never globs. `document_kind`
selects `scene` or `prefab`; omit it to include both. Recipe records participate
in the guarded inventory but have no entity rows. Entities are addressed by
document and entity UUID; prefab source IDs remain distinct from expanded
instance IDs.

Component filters are **all-of**: every requested registered component must be
present. An unknown component name is an error, even if no entity would match.
All predicates must also match. Predicates and selected fields use nonempty
entity-relative JSON pointers; escape a literal `~` as `~0` and `/` as `~1`.
They inspect authored JSON, including custom fields, without evaluating gameplay.

`eq` requires an explicit `value`. Numeric equality uses the engine's semantic
canonicalization: `1` and `1.0` compare equal, as do signed zeros; values are never
rounded to make them agree. A missing field does not equal JSON `null`. An
`exists` predicate matches any present value, including `null`, and must omit
`value`. Unknown fields, malformed pointers, duplicate selections and duplicate
wire JSON keys fail explicitly.

Entity rows include `path`, `document_kind`, `document_id`, exact-byte
`document_revision`, `entity_id`, `label`, `parent`, sorted `component_types`,
`ownership` and the requested `fields`. Each projected field is
`{"path": "/some/pointer", "exists": true, "value": ...}`. A missing field has
`exists: false` and `value: null`; a present null has `exists: true`.
Omitting `fields` returns identity/ownership metadata with an empty field list.

Ownership is `local`, `prefab_source`, `prefab_instance_anchor` or
`prefab_instance_member`. Source metadata identifies the template UUID, semantic
prefab revision and template-local entity UUID; anchors have no source entity.
Composed sources expose their resolved inherited/nested entities with
`projection: "resolved_prefab"` and `effective_entity_id`. A missing root-local
entity has `source_entity_id: null`; the returned row is not a direct source-edit
path. Follow `provenance_operation: "prefab.inspect"` to inspect field origins and
typed parameter contracts. Composition anchors also expose their pinned root.
See [prefab composition](../reference/prefab-composition.md).
Instance records identify their anchor UUID, instance UUID and authored source
path. If the template source is inventoried, its current document path and exact
revision are included separately. These are explicit link observations, not a
claim that a particular current field is inherited or unmodified.

Ask for the fields needed to decide the next operation. A selected value or row
that exceeds the output budget returns an error; it is never silently shortened
or dropped. Earlier complete rows can be returned first, with a cursor that
reaches the oversized row on the next page.

## Find asset consumers

```json
{
  "operation": "asset_consumers",
  "asset_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "limit": 25
}
```

Supply the actual lowercase SHA-256 asset ID. Rows carry the entity
identity/ownership columns plus `asset_id`, `component`,
`field` (a concrete component-relative pointer) and `kind`. Their `fields` list is
empty. The selected application's [typed asset declarations](../reference/asset-dependencies.md)
are the only reference authority, including bounded collection selectors and
custom plugin fields. Hash-shaped strings in undeclared fields, resource defaults
and assets chosen only by runtime code are outside this contract. Recipes guard
provenance; their asset IDs are not reported as runtime consumers.

## Pages and exact observations

Responses use `format: "engine_project_query"`, `version: 1` and `read_only: true`, with `coverage` and `limits` metadata. Paged responses contain `rows`,
`observation`, `matched_count` and `next_cursor`. Rows sort by document path,
entity UUID and, for consumers, component/field/kind. To continue, send the
returned cursor unchanged with the same operation, filter, selected fields or
asset ID. The page size may change within
its bounds. `next_cursor: null` means there are no further rows. Cursors bind the
selection and observation; they are not offsets into whatever content happens to
exist later.

A `ProjectObservation` contains four lowercase SHA-256 identities:

| Field | Meaning |
| --- | --- |
| `project_id` | Canonical project root identity |
| `inventory_hash` | Complete discovered authored document read set, including exact byte revisions and document UUIDs |
| `validation_catalog` | Selected application's authored validation contract |
| `runtime_catalog` | Selected application's runtime contract and application identity |

The inventory includes **all** discovered scenes, prefab sources and tracked
recipes, including documents with no matching rows. Changing, deleting or adding
an authored document invalidates the observation. A whitespace-only source edit
also changes its exact-byte revision. A new nonmatching document still matters:
the original query consumed the complete inventory to establish what matched and
what did not. Catalog or selected application changes also invalidate it.

The scanner excludes hidden directories, build/output directories and recognized
export packages using the asset pipeline's shared rules. It rejects aliases,
symlinked content, invalid authored documents and pending decisions rather than
silently omitting potential matches. Immutable runtime blobs are not authored
documents in the inventory. This is a bounded rescan on every request, with no
persistent index or incremental query cache.

## Carry a query into an edit

Keep the first response's original `observation`. When ready to publish, verify it
and obtain the complete transaction read set:

```json
{
  "operation": "guards",
  "observation": {
    "project_id": "<original project_id>",
    "inventory_hash": "<original inventory_hash>",
    "validation_catalog": "<original validation_catalog>",
    "runtime_catalog": "<original runtime_catalog>"
  }
}
```

The angle-bracket values above stand for the exact returned hashes. `guards`
rescans against that observation and returns the complete `read_set`, validation
catalog and discovered world roots. It fails on staleness instead of replacing the
observation with a newer one.

For a query-derived `engine_transact` request, supply the original observation as
`query_observation`, copy the complete returned `read_set` including unchanged and
nonmatching documents, and retain the original validation catalog. Add absence
guards for new write destinations as required by the transaction contract. Use
`operation: "apply"` only for a scene-only read set. Use
`operation: "apply_content"` when the read set contains prefabs or recipes, even if only a
scene is changing. Mixed transactions can write scenes and recipes; prefab
sources remain read guards only. Preserve the returned world roots for candidate
world validation. See [project transactions](project-transactions.md).

The transaction checks the observation again under the project guard before
staging a new decision and requires every observed document in its read set. A
matching historical committed retry is looked up first, so retrying the identical
request after its own successful publication returns its original receipt. Keep
the same request ID and payload when an outcome is uncertain. After a confirmed
conflict, query again and reconsider the edit; never substitute fresh guards into
an old proposal blindly.

Asset pipeline `prepare` also accepts the original `query_observation`. It checks
that observation before deriving a plan, and its normal preparation hash and
complete read set continue through reviewed publication. Query results do not
invent importer bindings, propagate prefab changes or authorize overwriting an
asset source. See [asset pipeline](../reference/asset-pipeline.md).

## Bounds and failure handling

The query reuses the asset inventory's existing scan bounds: 64 authored
documents, 64 MiB combined source bytes, 10,000 directory entries, 10,000 declared
asset dependency edges and 32 directory levels. Each authored document retains
its existing 8 MiB bound. Request JSON is limited to 64 KiB. Pages accept 1–100
rows with a default of 25; filters allow 64 exact paths, 16 component names and 16
predicates, with at most 32 selected fields. Paths and pointers are limited to
1,024 bytes and component names to 128 bytes. Each result's compact JSON encoding
is limited to 64 KiB including metadata; transport envelopes and pretty-printing
add overhead. A page may contain fewer than its requested row count to fit.
Every returned row is complete, and the complete guard read set is never
truncated. Discover current bounds through `query_limits`.

| Failure | Meaning and next step |
| --- | --- |
| `invalid_query` | Fix request shape, pointers, component names or JSON syntax; no query result was admitted |
| `query_limit`, `asset_inventory_limit`, transport `size_limit` | Narrow the request/projection or reduce inventory size within the published contract |
| `stale_query_cursor` | Cursor does not belong to this selection or offset; restart the intended query |
| `stale_query_observation` | A consumed identity changed; re-observe and reconsider the decision |
| `query_read_set_incomplete` | A proposed transaction omitted or replaced an original read guard |
| `pending_recovery` | Resolve the existing pending transaction through its normal recovery operation before querying |

HTTP maps stale query observations/cursors to 409 and query request/output limits
to 413; MCP preserves structured engine errors. MCP rejects duplicate JSON keys
at its JSON-RPC wire boundary before a tool can run.

This API provides explicit authored selection and declared-reference traversal.
It does not infer arbitrary natural-language relationships, query live ECS state,
run gameplay to find consumers, or replace isolated debugger queries.

## Verification

```sh
cargo test -p engine_cli --test it --locked -- project_query:: project_query_transports:: query_publication::
python3 scripts/check-project-query.py --output NEW_DIRECTORY --export
```

The proof output must be a fresh directory. Unit/transport tests cover the shared
selection, pagination, observation and error contracts. The project harness adds
compiled application and workflow evidence, measuring query-plus-guards and full
asset inspection separately from pagination and negative controls. The extra
guard call and metadata can make a small query cost more calls or bytes; the
harness does not assume savings. Inspect its retained report before claiming any
game, export or rendering result. Automated acceptance is distinct
from a future fresh-agent productivity evaluation.

The [October 8 acceptance record](../evidence/project-query-acceptance.json) retains the
Tactics proof and actual CLI reply sizes. Selecting its campaign texture returned
2,920 bytes versus 163,478 for full-scene inspection, with one call each. Looking
up the ten known atlas consumers plus complete guards returned 12,388 bytes in
two calls, versus 14,063 bytes in one full asset-inspection call. These comparisons
exclude build, publication and verification calls; they measure this fixture's
transport cost, not general agent productivity or query latency.
