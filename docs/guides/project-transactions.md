# Guarded project transactions

Use a project transaction when one authoring change spans several scene documents: for example, create a mission, connect it to the hub's world graph, and update the hub's UI together. `Project::transaction` is the shared implementation behind `engine transact`, MCP `engine_transact`, and HTTP `POST /api/transact`.

A successful receipt means the entire declared document group was published. It does not activate the new scenes in a running game, compile Rust, or migrate a save. The receipt's `runtime` is `not_attached`.

## Observe, propose, publish

1. Run `engine schema` from the directory containing the desired `engine.toml` to discover `transaction_schema`; `engine capabilities` reports `transaction_limits`. Inspect the affected scenes and resolve the affected world with `engine world --project ROOT --request world-request.json` (`{"path":"scenes/hub.scene.json","op":"inspect"}`).
2. Put every scene you read into `read_set`, including unchanged world members. Copy `document_id`, exact-byte `document_revision`, and `validation_catalog` from those observations. Give a new scene a fresh UUID and an absence guard (`revision: null`).
3. Put complete replacement scenes in `writes`. Keep each guarded UUID. Explicit `null` deletes an existing guarded scene. Include affected graph roots in `world_roots`; graph definitions present in the final read set are also detected automatically.
4. Submit one request. Reuse the same request ID and identical payload after an uncertain outcome. After a confirmed conflict, inspect again and reconsider the change before making a new request.

```sh
engine transact --project ROOT --request group.json
```

The request below illustrates the shape. Replace the scene placeholders with complete scene objects and the guards with actual observations; placeholders are not accepted by the API.

```json
{
  "operation": "apply",
  "request_id": "add-canal-loop-01",
  "validation_catalog": "OBSERVED_CATALOG_SHA256",
  "read_set": {
    "scenes/hub.scene.json": {
      "document_id": "OBSERVED_HUB_UUID",
      "revision": "OBSERVED_HUB_DOCUMENT_SHA256"
    },
    "scenes/mission.scene.json": {
      "document_id": "OBSERVED_MISSION_UUID",
      "revision": "OBSERVED_MISSION_DOCUMENT_SHA256"
    },
    "scenes/canal.scene.json": {
      "document_id": "NEW_CANAL_UUID",
      "revision": null
    }
  },
  "writes": {
    "scenes/hub.scene.json": "COMPLETE_HUB_SCENE_WITH_UPDATED_GRAPH_AND_UI",
    "scenes/canal.scene.json": "COMPLETE_NEW_CANAL_SCENE"
  },
  "world_roots": ["scenes/hub.scene.json"]
}
```

The final combined candidate is validated before any scene is changed. A newly added world edge can point to an anchor in a newly created scene in the same group. The registry's normal scene/component/entity-reference checks, referenced asset integrity and type checks, and selected world graph/member/anchor checks still apply. Expanded prefab-instance components and linked instance metadata are ordinary scene content and may be included in the candidate.

`read_set_incomplete` identifies a world dependency that was not guarded. The operation does not silently read that scene and invent a guard. `validated_worlds` in the receipt identifies exactly which roots and final bundle revisions were checked. Unrelated worlds outside the observed read set are not globally validated: callers editing a member scene must include the roots whose consistency they intend to preserve. Prefab source files and archives, Rust source, immutable asset blobs, manifests, arbitrary files, and build selection are not transaction writes.

## Tracked asset recipes and scene changes

`operation: "apply_content"` extends the same journal to a narrowly defined mixed
group. Its `writes` contains complete scene objects, complete tracked asset recipe
objects under `asset-sources/*.asset.json`, or explicit null deletions. The other
fields retain the ordinary `apply` contract. Existing `apply` requests remain
scene-only.

Each recipe has a canonical UUID in its top-level `id`; guard it with that UUID
and the exact source-byte revision, or null for an absent recipe. Current recipe
format, bounds, importer and generated-baseline validation run before publication.
The asset authoring operation additionally validates its source hash, dependency
inventory and generated scene changes. This transaction layer does not compile
recipes or copy source files.

Mixed read sets may include `.prefab.json` dependencies. A dependency pinned in a
composed source may resolve from verified history while its live path is absent;
retain its explicit null-revision read guard through publication, retry and undo.
Every consumed live dependency in a composed closure requires its original exact
guard, including unchanged sources and these absent paths. Their resolved template
UUID, exact bytes, current component validation and referenced assets are checked.
Prefab sources are always unchanged read dependencies: even an identical prefab
write is rejected. They remain managed by the prefab authoring API. World
validation uses only actual scenes and still requires every final member guard.

The mutable recipe and its affected scenes share one decision, recovery and undo.
Immutable content-addressed blobs are installed separately before publication;
a failed precommit may leave an unreferenced blob but cannot publish half the
mutable group. A recipe or prefab document has `scene_revision: null` in its
receipt. Their byte revisions and document UUIDs remain fully guarded.

`apply_content` may also carry `request_context_digest`, a lowercase SHA256 of an
immutable enclosing authoring request. It is retained in the committed receipt.
An enclosing operation uses this digest to look up its original result before
recomputing a plan against source already changed by the first attempt. Changed
context returns `request_id_conflict`; a matching retry returns the earlier
receipt even after later edits or undo. This does not replace the transaction's
own full `request_digest` check. Keep the original prepared request and guards.

Import preparation uses the same document admission before reporting a candidate
ready. It checks path aliases, document counts, byte and receipt limits, complete
world graphs, and scene/prefab assets with its detached proposed-asset resolver.
This observation refuses pending scene or group decisions instead of recovering
them. Request and receipt size preflight reserve the maximum legal request ID
and enclosing digest so later publication metadata fits within the same bounds.

## Receipt, retry, and grouped undo

A receipt contains the request and transaction IDs, request digest, admitting catalog, operation kind, optional `undo_of`, and a `documents` array. Each document records its before/after byte revisions, final semantic scene revision when applicable, and whether it was a write or an unchanged read dependency. Null byte revisions denote absence. `visibility: "cooperative_project_lock"` describes the isolation boundary.

```json
{"operation":"status","request_id":"add-canal-loop-01"}
```

`status` returns the original committed receipt. Reusing a request ID with a different payload returns `request_id_conflict`. Request IDs for project groups have their own namespace, distinct from legacy single-scene receipts.

Undo is another guarded, validated group. Inspect the current documents, supply fresh guards, and include any additional dependencies needed to validate the restored world. Every originally written path must still equal that group's published revision; otherwise undo returns `undo_conflict` or `revision_conflict` without overwriting later work.

```json
{
  "operation": "undo",
  "request_id": "undo-canal-loop-01",
  "transaction_id": "ORIGINAL_TRANSACTION_UUID",
  "validation_catalog": "CURRENT_CATALOG_SHA256",
  "read_set": {
    "scenes/hub.scene.json": {
      "document_id": "HUB_UUID",
      "revision": "CURRENT_HUB_DOCUMENT_SHA256"
    },
    "scenes/mission.scene.json": {
      "document_id": "MISSION_UUID",
      "revision": "CURRENT_MISSION_DOCUMENT_SHA256"
    },
    "scenes/canal.scene.json": {
      "document_id": "CANAL_UUID",
      "revision": "CURRENT_CANAL_DOCUMENT_SHA256"
    }
  },
  "world_roots": ["scenes/hub.scene.json"]
}
```

Undo restores exact archived before bytes and deletes a scene or recipe created by the original group. Undoing a deletion restores its bytes. An undo can itself be undone using its receipt and current guards. Do not name a root in `world_roots` if that undo removes its world definition or deletes the root. Undoing recipe metadata does not remove an immutable asset blob or rewrite the external source file.

## Edits derived from project queries

An authored [project query](project-query.md) returns an `observation` pinning the
complete inventory and selected application's validation/runtime catalogs. Ask
the query `guards` operation for that original observation's complete `read_set`,
`world_roots` and `validation_catalog`. Pass the observation as `query_observation`
on `apply` or `apply_content`. Use `apply_content` when the read set includes
prefab sources or asset recipes, even when the proposed writes contain only scenes;
ordinary `apply` retains its scene-only path contract.

Publication rechecks the observation while holding the project guard. New or
removed documents, changes to nonmatching documents and changed catalogs reject
the proposal with `stale_query_observation`. Every originally consumed document
must appear with its exact identity/revision in `read_set`; an omitted or mismatched
entry returns `query_read_set_incomplete`. New document writes additionally need
their normal absent guards. A read set on its own does not guard against newly
created consumers; retain `query_observation` when the decision came from a query.

Exact committed retries are looked up before this new-edit admission check. They
return the original receipt even though the successful write changed the observed
inventory. A changed payload under the same request ID still conflicts. Never
replace the observation in an uncertain retry. After a confirmed stale rejection,
query again and reconsider the candidate before submitting a new reviewed request.
Recovery completes a durable decision without reevaluating the query: its archived
complete read set, original catalog and existing third-value checks remain authoritative.

## Recovery and visibility

The project advisory lock is acquired before prefab/content and scene locks. Project inspect/discovery, scene edits, world resolution, prefab operations, asset operations, scenario source pinning, and export source reads share it. Source locks are released before simulation startup/stepping or isolated debugger worker execution. Compilation and application dispatch happen before taking the authored lock. Another author can commit
an edit while game startup runs for scene inspection, creation or file simulation.
The running operation reports the scene and revision it originally read. A later
inspection sees the new revision.

The journal stages bounded before/after snapshots and syncs them, then publishes one durable decision marker. Before completing that decision, recovery checks **every** declared file. Written files must contain their recorded before or after bytes; unchanged dependencies must contain their recorded before bytes. Any third value stops recovery before any remaining group file is written. The conflicting path and hashes are reported; archived decisions are retained for reconciliation.

```json
{"operation":"recover"}
```

Ordinary Project reads and writes complete a pending group before proceeding. Read-only observation paths used by profiling/debugger admission reject it with `pending_recovery` instead of changing authored files. Lock metadata may still be created. `recover` reports `status: "ready"` once no group remains pending; retrieve the original receipt by request ID.

A durable decision is not a new edit during recovery. Recovery verifies the journal hashes, UUIDs, bounds, and current before/after values, then rolls forward the already admitted bytes. It repeats file and directory durability barriers even for an already published/deleted document before making the receipt durable. It does **not** rerun a newer application's validators or require referenced assets to remain present. The receipt preserves the original admitting catalog. Neutral `status` and `recover` bypass application dispatch and therefore remain available when the current game build or manifest is broken. A later inspect or validation may separately diagnose newly incompatible source or missing assets. New transactions and undo always validate against the current catalog and assets.

`transaction_pending` means a durable decision exists or publication has an uncertain outcome. Keep the exact request and its ID. A process interruption before the decision leaves only unreferenced staging files and makes no scene changes. An interruption after the decision is recovered before cooperative readers can see the group. Post-decision I/O errors retain the recovery marker and structured cause.

This is cooperative atomic visibility, not a filesystem-wide atomic rename. Readers that ignore the project lock may see intermediate files. Uncontrolled writers can race advisory locks; recovery refuses observed third values but cannot isolate such a writer. Legacy `apply` without `--project` remains single-file mode and does not acquire this project lock. Journal hashes detect corruption, not an adversary able to rewrite the journal and recompute hashes.

## Bounds and path identity

- At most 64 guarded documents, 64 writes, and 64 explicit world roots.
- Compact serialized request: at most 8 MiB. Existing transport wire limits still apply. Large scenes therefore permit fewer writes per group.
- Each document: at most 8 MiB; kind-specific recipe/template bounds also apply. Combined archived before **plus** after bytes, including unchanged read dependencies: at most 64 MiB.
- Receipt: at most 128 KiB. Relative document path: at most 1,024 bytes.
- Scene paths end in `.scene.json` (or are named `scene.json`). Mixed groups additionally admit `asset-sources/*.asset.json` writes and `.prefab.json` reads. All paths use canonical relative spelling and single `/` separators, with no hidden, dot, parent, absolute, or symlink components.
- Declared paths must be distinct after canonical resolution and case-insensitive comparison. Existing physical aliases are also rejected on Unix. Existing Unicode scene paths are supported; missing components of a newly created path must be ASCII, avoiding ambiguous case/normalization aliases on different filesystems.

## Code and focused checks

`crates/engine_cli/src/transaction/mod.rs` defines requests, schema, limits, and dispatch. `lock.rs` owns the advisory lock; `document.rs` defines allowed kinds and typed source validation; `validation.rs` admits the guarded final overlay; `journal.rs` owns decisions, publication, recovery, and grouped undo. Existing `store.rs` continues to own the single-scene journal.

```sh
cargo test -p engine_cli --lib transaction --locked
cargo test -p engine_cli --test it --locked -- transaction_transports::
cargo test -p engine_cli --test it --locked -- worlds::
cargo clippy -p engine_cli --all-targets --locked -- -D warnings
```

Recovery tests retain actual staged files and stop at before/partial/complete publication boundaries. They cover complete-read-set conflict preflight, interrupted commit markers, corrupt snapshots, changed catalog admission, cooperating reader exclusion, alias rejection, world-plus-new-scene publication, mixed recipe/scene decisions, read-only prefab guards, exact grouped undo, context-bound retry, and compatibility with the single-scene journal. Native tests establish these filesystem contracts; they do not establish browser UI behavior.
