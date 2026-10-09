# Tested prefab rollouts

`change.prepare_prefab_rebase` prepares every scene instance linked to one
explicit prefab source as one immutable change. Agents supply a compact intent
and an original project observation; the engine derives the complete scene
writes and read guards. It preserves placement, stable entity IDs, anchor
components and explicit instance overrides. Any conflicting instance rejects the
whole preparation.

The operation uses the existing `Project::change`, CLI `engine change`, MCP
`engine_change` and HTTP `POST /api/change` surfaces. It requires the selected
application to be current and never compiles it, runs game startup, changes the
prefab source or publishes scenes during preparation.

## Prepare an explicit rollout

First update the template with the existing guarded `prefab put` or `capture`
operation. Those operations retain historical template versions used to recognize
inherited instance data. A source update and its scene rollout are separate
decisions. Existing instances keep their previous expansion until explicitly
rebased.

After the source update, query the project and retain the response's original
`observation`. Discover the mandatory regression suite with
`{"operation":"suite"}` through `engine change`. Then submit:

```json
{
  "operation": "prepare_prefab_rebase",
  "request_id": "rollout-enemy-template-1",
  "observation": {
    "project_id": "<original project_id>",
    "inventory_hash": "<original inventory_hash>",
    "validation_catalog": "<original validation_catalog>",
    "runtime_catalog": "<original runtime_catalog>"
  },
  "source": "prefabs/enemy.prefab.json",
  "suite": {"suite_id": "<observed suite_id>", "timeout_ms": 30000},
  "cases": []
}
```

Replace the placeholders with the exact returned hashes. Manifest projects must
pin their complete declared suite; optional `cases` add focused behavior checks.
Legacy projects without a manifest must provide fixed cases explicitly. Test
shapes and budgets are the same as ordinary [change preparation](changes.md).

The source path must exactly match a discovered canonical `.prefab.json` path.
Selection covers all scene anchors whose authored `link.source` equals that
path, including inactive scenes. No label matching, inferred ownership, partial
selection or automatic nested-prefab propagation occurs. The source's template
UUID must agree with each link.
Links with that same template UUID but a different or missing source are
ambiguous provenance and block preparation. This includes historical path aliases;
the operation never silently normalizes them, skips them or adopts unlinked data.

Preparation checks every matched instance, including those already on the
current template revision. For older instances it reads the archived baseline,
verifies its semantic hash and template identity, and applies the existing pure
rebase algorithm. Generated children must still match the old expansion plus
their explicit overrides. Untracked edits are conflicts; preparation never
converts them into overrides or discards them.

The engine derives all read guards and world roots from the complete original
inventory. A concurrent edit or newly discovered document invalidates that
observation. Final scene and world admission uses the ordinary transaction
validator. Scenes with no changes are read dependencies, not writes.

## Review, evaluate and publish

The result is the ordinary `candidate_id`, with a `prefab_rebase` report that
identifies the exact source revision, semantic template revision, matched,
rebased and current instance counts, affected scenes and per-instance entity
changes. The compact report includes up to 32 complete instance rows within a
64 KiB row budget, with explicit omission
metadata and a hash of the complete report. An evaluation `bundle` retains the
full report alongside the exact resolved scene writes and before/after inputs.
`full_report_sha256` uses `engine_core::canonical_hash` and its versioned
`engine-semantic-json-v1` typed binary digest encoding, disclosed as
`engine canonical JSON` in `full_report_hash_encoding`. This hashes typed values
with exact binary64 number semantics; it does not hash sorted JSON text. It is
independent of object-key serialization order and can be checked against the
report extracted from the bundle using the independent JavaScript
[`canonicalHash` helper](../scripts/character-evaluation-helpers.mjs).

Preparation establishes static validity. Run `evaluate`, or `job_start` followed
by `job_status`, and check the candidate's `passed` result. Every pinned mandatory
case and additional case must pass before `publish` can commit. Tests cover
their fixed action tapes and assertions; merely discovering an instance does not
establish that a scenario exercises it. Browser rendering remains a separate
check when the template changes presentation.

Publication uses the exact tested scene bytes. It never re-reads a historical
template to regenerate a rebase. Changing or losing an archive after preparation
does not change retained evidence. Changing the live source, any consumed scene,
inventory membership, suite or selected build rejects a new publication. Use the
same request ID and payload after an uncertain response; exact preparation and
publication retries return the recorded result, including after publication has
changed its own observation.

One existing project transaction publishes the affected scenes. Its grouped undo
restores their previous bytes, with the usual fresh undo guards. Undo does not
revert the earlier prefab-source update. If source and instances must be changed
again, explicitly prepare another rollout.

## Conflicts and bounds

Missing or corrupt historical baselines, changed template identity, untracked
child edits, removed override targets, deterministic-ID collisions and dangling
declared references to children removed by the rollout block preparation. This
check uses declared string, null or flat-array entity references; it does not
infer references in arbitrary custom data. Conflicts identify the scene,
diagnostic path and instance when applicable, and keep
bounded diagnostic details. No successful subset is published or admitted as a
candidate. Repair the ownership/source problem, observe again, and reconsider
the rollout. Never refresh an old observation blindly.

The source inventory retains its 64-document/64 MiB limits. A rollout allows at
most 256 matched instances; historical baselines have a separate cumulative
64 MiB budget, and the full derivation report is capped at 1 MiB. At most 32
conflicts are included in a failure reply, with omitted
counts disclosed. Resolved writes retain the normal 8 MiB preparation request
bound and all transaction and artifact limits. No matches and an entirely
current, verified selection return explicit no-op errors instead of creating a
meaningless candidate.

Instances are rebased in deterministic scene-path and UUID order. Each rebase
validates its resulting scene. A change that requires several temporarily
invalid intermediate expansions can therefore be rejected even if a manually
assembled final scene would be valid. This conservative contract does not
reorder operations or weaken validation to find an accepted result.

This feature does not edit prefab sources, propagate nested templates, infer
custom entity references, compile candidate Rust or migrate live game state.

## Verification

```sh
cargo test -p engine_cli prefab --locked
cargo test -p engine_cli --test prefab_changes --locked
python3 scripts/check-prefab-changes.py --output NEW_DIRECTORY --cache-from examples/tactics-game
```

The tests exercise override and identity preservation, archive integrity,
complete-selection conflicts, stale observations, transport parity, fixed native
evidence, exact publication retries and grouped undo.

The [acceptance record](prefab-changes-acceptance.json) separates the full CLI
regression run, final focused/lint checks and the compiled-game proof. The final
private Lumen Tactics run exercises all five mandatory cases plus two new-value
previews across two linked scenes. All seven candidate runs pass; the two preview
baselines intentionally fail because they retain the previous template values.
It verifies the exact bundle, publication/retry and grouped undo over 2,292
native ticks. This adds no GPU, performance or general agent-productivity claim.
