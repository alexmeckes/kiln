# Development driven by coding agents

Decision: preserve the conventional runtime foundations—typed gameplay systems,
physics, rendering, animation, audio, input and resource ownership—but make
structured authoring operations the primary development surface. Studio is a
client for inspection, review and visual debugging. An agent must not need to
manipulate editor controls to perform an otherwise supported authoring task.

This is an architectural direction, not evidence that agents outperform another
engine. The existing evaluation protocol remains the way to
measure verified completion, intervention, failures and edit-to-evidence cost.

## What changes

1. **Authoring has explicit ownership and provenance.** Stable semantic identities,
   typed recipes and generated baselines distinguish an importer's output from
   local gameplay/content decisions. Runtime content hashes remain immutable.
   The [asset pipeline](../reference/asset-pipeline.md) is the first new implementation of this
   rule: reimport explains and merges its effect before publication.
2. **Compound operations produce reviewable plans.** Prefer operations such as
   prepare-character, reimport-source and transact-world over scripts of pointer
   clicks. The contract for new compound plans is a complete consumed read set,
   bounded structured changes, conflicts and original guards. These operations
   reuse one application-owned validation boundary rather than duplicating rules
   in individual transports.
   Existing immutable-asset fragment preparation remains read-only; its later
   scene publication must acquire the destination's observed guards.
3. **Observation is an API contract.** Agents need identities, dependency edges,
   failure paths and selective state queries. Large JSON dumps should not become
   the default interaction. [Authored project queries](../guides/project-query.md) now
   provide bounded pages of selected entity fields and declared asset consumers,
   with original observations that guard later preparation/publication. The
   conservative complete scan remains limited to 64 documents. A persistent index
   is a future scalability improvement; paging alone does not enlarge the scan.
4. **Verification is part of ordinary iteration.** A workflow can inspect, propose,
   validate, simulate and publish with recorded evidence. Static admission,
   successful simulation, actual browser rendering and subjective play review are
   different claims. No operation may silently strengthen one into another.
   [Article IX](../../CONSTITUTION.md#article-ix--verifiable-gameplay-and-continuous-correctness)
   applies this distinction to gameplay. A damage-free playthrough shows what
   happened with one seed and input sequence. The game author decides whether
   taking damage on another route is a bug.
   [Article X](../../CONSTITUTION.md#article-x--verify-what-players-see)
   asks what was visible at that input. Keep the gameplay witness, the rendered
   frames and the recorded review together. A verified health change can still
   leave the player looking at an empty HUD. [Visual verification](../guides/visual-verification.md)
   makes that difference testable.
5. **Failures support deliberate repair.** Unknown references, stale revisions,
   ambiguous node identities and competing edits should return actionable paths
   and expected/actual data. A conflict does not authorize silently selecting a
   newer guard or guessing an asset mapping.

## What stays conventional

Use readable Rust for algorithms and plugins, with schema-backed data for tuning,
content and composition. A bespoke natural-language runtime or opaque prompt DSL
would add ambiguity to compilation and debugging. The planning agent lives outside
the engine; the runtime does not need a model to render or simulate a finished game.

Keep exact replay where the engine currently promises it. GPU presentation and
physical audio need device-aware evidence rather than an invented cross-device
bit-identity guarantee. Keep clear capability/resource bounds. Agent authorship
does not remove the need for fast builds, efficient assets, robust target support
or understandable APIs.

Human-facing tools still matter for reviewing art, control feel and the playable
result. Elaborate drag-heavy authoring tools have lower priority when their work
is already expressible through good structured operations. Pure tool compliance
cannot establish whether a game is enjoyable.

## Priorities for an agent-only authoring workflow

Optimize the complete edit-to-evidence loop: relevant context bytes, build latency,
repair attempts and verified result quality. Runtime frame time remains essential,
but it is a separate performance budget from the developer's iteration loop.
[Dependency-aware builds](build-identities.md) now separate editor, presentation,
authoring and simulation inputs. Studio-only edits repackage browser sources;
renderer edits compile Wasm; native authoring changes refresh validators and their
guards. Compatible changes preserve exact saves because checkpoint compatibility
uses the simulation identity, while the publication identity verifies the complete
native/Wasm/browser payload. Shared and uncertain dependencies are conservatively
promoted; a filename alone is not evidence that an input is presentation-only.

The current authored query API joins typed asset declarations to bounded entity
selection and explicit prefab ownership. A query can identify a changed asset's
authored consumers, retain the exact observed inventory and carry that observation
into a reviewed update. It does not interpret natural-language questions, infer
arbitrary relationships or inspect live runtime state. A new or nonmatching
source document still invalidates the original decision basis.

[Executable change plans](../guides/changes.md) connect bounded scene updates to isolated
baseline/candidate experiments. Preparation pins original observations, complete
read guards, proposed writes and fixed scenario cases. Evaluation retains failure
and reproduction evidence; publication applies exactly the passing candidate
through the transaction journal. Agents can repair a rejected proposal without
changing authored scenes. These contracts cover explicit test cases against the
selected application, not candidate Rust compilation or untested gameplay.
Manifest projects also pin their complete declared scenario suite, with exact
test-file guards independent of build freshness. Edit-specific cases supplement
that suite; agents cannot omit an existing regression merely by supplying a
smaller `cases` array. A changed test requires a new reviewed proposal.
[Tested prefab rollouts](../guides/prefab-changes.md) add a reusable compound operation:
one observed source derives every linked scene instance, preserves explicit
overrides and enters that same fixed-test publication path. Its compact request
avoids requiring an agent to reconstruct every affected scene. This is a workflow
capability, not a measured productivity improvement. Query scalability and further
compound operations remain separate investments.

Parallel authors need explicit ownership and guarded read sets. Use transactions
for publication and separate candidate workspaces for experiments; a successful
simulation must never silently overwrite another agent's intervening edits.
Persist recipes, decisions and reproducible evidence in the project. Do not make
correctness depend on a particular agent's conversation history.

Plugin contracts now include [typed asset dependency declarations](../reference/asset-dependencies.md).
The original reimport proof exposed a custom Tactics campaign texture used to spawn
sprites at runtime: changing built-in references left that field unchanged. Plugins
can now declare authored component asset fields once for inspection, validation,
reimport planning and export closure. Reimport ownership still requires an explicit
binding. The shared resolver has bounded field, array and map traversal, with
declarations included in catalog identity. Resource defaults and arbitrary runtime
asset choices remain outside its scope; hash-shaped strings have no inferred
meaning. The original workaround and its acceptance evidence remain historical.

## Next evidence

Freeze a version of the SDK and give unfamiliar agents asset update and repair
tasks: replace a character source while preserving custom action clips, update a
shared atlas without breaking collision/projections, and diagnose a conflicting
reimport. Compare matched workflows under the prespecified evaluation rules.
Record failures, unrelated edits, intervention and time to independently verified
completion. The automated game harness is implementation acceptance; it is not
this future productivity evaluation.
