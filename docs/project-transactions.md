# Guarded project transactions

Use a project transaction when one authoring change spans several scene documents: for example, create a mission, connect it to the hub's world graph, and update the hub's UI together. `Project::transaction` is the shared implementation behind `engine transact`, MCP `engine_transact`, and HTTP `POST /api/transact`.

A successful receipt means the entire declared scene group was published. It does not activate the new scenes in a running game, compile Rust, or migrate a save. The receipt's `runtime` is `not_attached`.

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

`read_set_incomplete` identifies a world dependency that was not guarded. The operation does not silently read that scene and invent a guard. `validated_worlds` in the receipt identifies exactly which roots and final bundle revisions were checked. Unrelated worlds outside the observed read set are not globally validated: callers editing a member scene must include the roots whose consistency they intend to preserve. Prefab source files and archives, Rust source, assets, manifests, arbitrary files, and build selection are not transaction writes.

## Receipt, retry, and grouped undo

A receipt contains the request and transaction IDs, request digest, admitting catalog, operation kind, optional `undo_of`, and a `documents` array. Each document records its before/after byte revisions, final semantic scene revision, and whether it was a write or an unchanged read dependency. Null revisions denote absence. `visibility: "cooperative_project_lock"` describes the isolation boundary.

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

Undo restores exact archived before bytes and deletes a scene created by the original group. Undoing a deletion restores its bytes. An undo can itself be undone using its receipt and current guards. Do not name a root in `world_roots` if that undo removes its world definition or deletes the root.

## Recovery and visibility

The project advisory lock is acquired before prefab/content and scene locks. Project inspect/discovery, scene edits, world resolution, prefab operations, asset operations, scenario source pinning, and export source reads share it. Source locks are released before simulation startup/stepping or isolated debugger worker execution. Compilation and application dispatch happen before taking the authored lock.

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
- Each scene: at most 8 MiB. Combined archived before **plus** after bytes, including unchanged read dependencies: at most 64 MiB.
- Receipt: at most 128 KiB. Relative scene path: at most 1,024 bytes.
- Paths must use canonical relative spelling and single `/` separators, end in `.scene.json` (or be named `scene.json`), and contain no hidden, dot, parent, absolute, or symlink components.
- Declared paths must be distinct after canonical resolution and case-insensitive comparison. Existing physical aliases are also rejected on Unix. Existing Unicode scene paths are supported; missing components of a newly created path must be ASCII, avoiding ambiguous case/normalization aliases on different filesystems.

## Code and focused checks

`crates/engine_cli/src/transaction/mod.rs` defines requests, schema, limits, and dispatch. `lock.rs` owns the advisory lock; `validation.rs` admits the guarded final overlay; `journal.rs` owns decisions, publication, recovery, and grouped undo. Existing `store.rs` continues to own the single-scene journal.

```sh
cargo test -p engine_cli --lib transaction --locked
cargo test -p engine_cli --test transaction_transports --locked
cargo test -p engine_cli --test worlds --locked
cargo clippy -p engine_cli --all-targets --locked -- -D warnings
```

Recovery tests retain actual staged files and stop at before/partial/complete publication boundaries. They cover complete-read-set conflict preflight, interrupted commit markers, corrupt snapshots, changed catalog admission, cooperating reader exclusion, alias rejection, world-plus-new-scene publication, exact grouped undo, and retry compatibility with the single-scene journal. Native tests establish these filesystem contracts; they do not establish browser UI behavior.
