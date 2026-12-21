# Tested prefab rollouts

`change.prepare_prefab_rebase` prepares every scene instance whose current or
recorded dependency closure includes one explicit prefab source as one immutable
change. Agents supply a compact intent
and an original project observation; the engine derives the complete scene
writes and read guards. It preserves placement, stable entity IDs, anchor
components, named instance parameters and explicit instance overrides. Any conflicting instance rejects the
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
Selection covers direct scene anchors and top-level composed instances whose
current or recorded pinned closure includes that path, including inactive scenes.
A removed dependency still matches its recorded closure so its former consumers
are included. Nested entities form one ownership group under their top-level
instance; they are not independently rebased. No label matching, inferred
ownership or partial selection occurs. Each instance root retains its template
UUID; a nested dependency does not become the instance root.
Links with that same template UUID but a different or missing source are
ambiguous provenance and block preparation. This includes historical path aliases;
the operation never silently normalizes them, skips them or adopts unlinked data.

Preparation checks every matched instance, including those already on the
current template revision. For older instances it reads the archived baseline,
verifies its semantic hash and template identity, and applies the pure rebase
algorithm. Composed instances reconstruct their old root source and its exact
pinned closure from immutable source archives. Named parameter arguments bind to
the new source's parameter definitions; explicit instance overrides apply after
those arguments. Removed parameters, incompatible bindings and invalid argument
values reject the complete proposal. Generated children must still match the old expansion plus
their explicit overrides. Untracked edits are conflicts; preparation never
converts them into overrides or discards them.

Pins are explicit. Updating `prefabs/door.prefab.json` does not change the door
revision pinned by `prefabs/room.prefab.json`, or by a variant based on that room.
To adopt the new door, explicitly update the room's source reference; to adopt
the new room in a variant, update that variant's base reference. Observe the
project again after these source decisions, then prepare the scene rollout.
Selection is dependency-aware, but it does not rewrite source documents or chase
latest dependency revisions. If the selected child changed while all matched
parents retain their old pins, preparation returns
`change_prefab_noop` with reason `pinned_dependencies_unchanged`, a bounded report
and the pin policy. Direct already-current flat instances retain the
`already_current` reason.

The engine derives all read guards and world roots from the complete original
inventory. A concurrent edit or newly discovered document invalidates that
observation. Final scene and world admission uses the ordinary transaction
validator. Scenes with no changes are read dependencies, not writes.

## Review, evaluate and publish

The result is the ordinary `candidate_id`, with a `prefab_rebase` report that
identifies the exact source revision, semantic template revision, matched,
rebased and current instance counts, affected scenes and per-instance entity
changes. Each row also identifies the root source and its previous/current
semantic revision, whether selection came from the direct source or the
current/recorded dependency closure, parameter/dependency counts, and the selected
dependency's previous/current pins. `overrides` counts explicit instance overrides,
excluding parameter-generated writes. For historical composed roots,
`previous_document_revision` is null: the verified `previous_source_revision`
and complete recorded closure identify the semantic baseline, without claiming
the archive retained the original source file's whitespace. The compact report includes up to 32 complete instance rows within a
64 KiB row budget, with explicit omission
metadata and a hash of the complete report. An evaluation `bundle` retains the
full report alongside the exact resolved scene writes and before/after inputs.
`full_report_sha256` uses `engine_core::canonical_hash` and its versioned
`engine-semantic-json-v1` typed binary digest encoding, disclosed as
`engine canonical JSON` in `full_report_hash_encoding`. This hashes typed values
with exact binary64 number semantics; it does not hash sorted JSON text. It is
independent of object-key serialization order and can be checked against the
report extracted from the bundle using the independent JavaScript
[`canonicalHash` helper](../../scripts/dev/character-evaluation-helpers.mjs).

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
most 256 matched instances; unique prefab source and historical baseline reads share a cumulative
64 MiB preparation budget, and the full derivation report is capped at 1 MiB. At most 32
conflicts are included in a failure reply, with omitted
counts disclosed. Resolved writes retain the normal 8 MiB preparation request
bound and all transaction and artifact limits. No matches and an entirely
current, verified selection return explicit no-op errors instead of creating a
meaningless candidate.

Instances are rebased in deterministic scene-path and UUID order. Each expansion
checks its source, generated ownership, overrides and collision constraints.
Whole-scene structural, declared-reference and asset validation runs after all
independent roots have been replaced. Intermediate mixed generations are never
published or evaluated. Any conflict rejects the complete proposal.

This feature does not edit prefab sources, automatically repin dependencies,
infer custom entity references, compile candidate Rust or migrate live game state.
Source updates and tested scene publication remain separate guarded decisions;
grouped scene undo does not revert earlier source repins.

## Verification

```sh
cargo test -p engine_cli prefab --locked
cargo test -p engine_cli --test it --locked -- prefab_changes::
python3 scripts/check-prefab-changes.py --output NEW_DIRECTORY --cache-from examples/tactics-game
```

The tests exercise override and identity preservation, archive integrity,
complete-selection conflicts, transitive selection, explicit-pin no-ops,
removed dependency selection, parameter/override preservation, stale observations,
transport parity, fixed native
evidence, exact publication retries and grouped undo.

The [acceptance record](../evidence/prefab-changes-acceptance.json) separates the full CLI
regression run, final focused/lint checks and the compiled-game proof. The final
private Lumen Tactics run exercises all five mandatory cases plus two new-value
previews across two linked scenes. All seven candidate runs pass; the two preview
baselines intentionally fail because they retain the previous template values.
It verifies the exact bundle, publication/retry and grouped undo over 2,292
native ticks. This adds no GPU, performance or general agent-productivity claim.
