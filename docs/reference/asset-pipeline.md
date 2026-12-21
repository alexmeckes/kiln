# Tracked assets and reviewed reimport

A recipe is an authoring document with a stable UUID. Runtime components still
reference immutable SHA256 content. Changing a source file never silently changes
a running game, a saved checkpoint, an unrelated consumer or an exported build.

The public operation is `engine asset-pipeline --project ROOT --request FILE`,
MCP `engine_asset_pipeline`, or HTTP `POST /api/asset-pipeline`. All three delegate
to `Project::asset_pipeline`. Discover the request schema through `engine schema`
or MCP tools. A manifest-backed project must already have a fresh selected build;
inspection and preparation never compile, select a build or run gameplay startup.

## Inspect, adopt, update

Put original supported assets in a project source directory such as `sources/`.
Source paths are canonical, confined project-relative paths, outside generated
asset storage and engine metadata. Copying/editing an original source file is an
ordinary content operation; publishing its effect on scenes uses the API below.

First inspect the source and dependency graph:

```json
{"operation":"inspect","source_path":"sources/board.png"}
```

The result reports the exact source hash, recipe paths/revisions, the full guarded
scene/prefab/recipe inventory, and concrete asset-reference addresses. Discovery
includes inactive scenes and dormant particle textures/audio variants. It uses
the selected application's [declared component references](asset-dependencies.md),
shared with admission/export. Plugins declare their asset fields through the typed
registry API; arbitrary custom strings are not inferred references. Missing blobs
can still be reported by inspection; candidate validation subsequently requires
valid content. Lumen Tactics declares the campaign texture used by runtime-spawned
sprites, so that field can be explicitly bound in the same atlas recipe as its
built-in consumers. Resource defaults and arbitrary runtime asset choices remain
outside this authored-component contract. Static preparation and native/Wasm
agreement alone cannot establish browser rendering or arbitrary game-code closure.

For a compact list of one asset's consumers, use the authored
[project query](../guides/project-query.md) `asset_consumers` operation. Its rows contain the
exact component and field addresses needed for explicit recipe bindings. Copy the
original query `observation` into `request.query_observation` when preparing a
recipe. Both preparation and publication recheck that inventory and application
identity, including newly added consumers. Source hashes, recipe revisions and
the preparation hash still guard their respective inputs. After a confirmed stale
rejection, query again and review the bindings; do not blindly refresh the guard.
An exact committed retry returns its historical receipt before checking the new
inventory, so keep the original request and observation for uncertain retries.
When a committed edit changes a scene embedded in Rust, the selected build goes
stale. Retrying the same apply can still read its committed receipt. Reusing that
ID with different inputs returns `request_id_conflict`. Review the changed inputs
and rebuild before inspecting, preparing, or applying a new edit.

Initial adoption requires an already imported immutable asset, a stable recipe
UUID and explicit bindings. Use the actual source hash and reference addresses
from inspection. For example:

```json
{
  "operation":"prepare",
  "request":{
    "path":"asset-sources/board.asset.json",
    "expected_revision":null,
    "source_hash":"SOURCE_SHA256",
    "track":{
      "id":"91000000-0000-4000-8000-000000000002",
      "label":"Board atlas",
      "source_path":"sources/board.png",
      "asset_id":"EXISTING_IMPORTED_SHA256",
      "importer":{"kind":"copy"},
      "bindings":[{
        "kind":"reference",
        "scene":"scenes/main.scene.json",
        "entity_id":"91000000-0000-4000-8000-000000000001",
        "component":"engine.tilemap@1",
        "field":"/texture"
      }]
    }
  }
}
```

`expected_revision` must be present. Null means the recipe path must be absent;
an existing recipe requires the exact observed revision. Initial copy bindings
must currently reference the adopted asset. Character adoption verifies generated
mesh/node/skin/joint ownership while allowing authored transforms, labels and clips.
Intervening authored anchors may contain only a 3D transform and must lead to the
original generated parent without crossing another imported node. They remain
local authored content; reimport does not take ownership of them.

Preparation returns `ready`, a `preparation_hash`, the original request/read set,
dependency impacts, candidate document hashes/sizes, exact changes, conflicts and
validated world revisions. Full candidate documents and generated baselines are
opt-in through `request.include_candidates:true`. Ordinary inspection likewise
omits generated baselines; use `include_generated:true` when those bytes are
needed. Both compact and detailed reports bind the complete internal candidate.
Preparation does not write recipes, scenes or imported blobs. `ready`
means the candidate passes static publication admission, not that gameplay,
visual quality, performance or enjoyment have been verified.

`documents[].candidate_hash` is a semantic canonical hash, not a file revision.
`candidate_bytes` measures compact JSON; published journal files use pretty JSON.
Use publication receipts or a new inspection for subsequent exact-byte revision
guards. Do not substitute a candidate hash as a document revision.

Publish the original reviewed request and hash with a stable request ID:

```sh
python3 -c 'import json,sys; p=json.load(sys.stdin)["result"]; print(json.dumps({"operation":"apply","request_id":"board-import-1","request":p["request"],"preparation_hash":p["preparation_hash"]}))' < prepared.json > apply.json
engine asset-pipeline --project ROOT --request apply.json
```

Here `prepared.json` is the complete CLI response saved from preparation. Apply
recomputes the plan under the project guard and checks its hash before publication.
A changed source, new scene/prefab/recipe, edited dependency, changed build/catalog,
or conflicting local edit invalidates the review. Never refresh a guard/hash
automatically.

For a subsequent source update, inspect with `{"operation":"inspect","path":
"asset-sources/board.asset.json"}`. Prepare with the same path, the original
`read_set[path].revision`, and the observed `source.hash`; omit `track`. The recipe
retains its UUID, source path, importer settings and bindings. Editing those
settings is a separate explicit authoring change, not an implicit reimport side
effect.

Only declared bindings update. Other consumers of identical old content are
reported as dependencies and deliberately retain their old immutable hash. This
allows two assets with identical initial bytes to evolve independently. Bind all
owned tilemap/level-map projections together: normal validation rejects a visual
texture projection that disagrees with its authored source.

## Ownership and merge semantics

Each recipe stores its previous generated baseline separately from current
scene data. Reimport compares that baseline, the current authored value and the
new generated value:

- An unchanged authored field accepts the source update.
- A field unchanged by the source retains its authored override.
- Identical changes on both sides are compatible.
- Different changes to the same field become explicit conflicts.

Objects merge recursively; arrays such as animation keys and ordered joint
palettes are atomic. Missing members differ from explicit null. Conflicting
previews retain local values, but `ready` is false and apply refuses publication.
Labels, extra components, custom clips and tuned root attachments survive when
those fields do not conflict with generated changes. Generated baselines are
recomputed from the pinned old content; hand-editing one does not bypass ownership.
Overlapping bindings within or across recipes are rejected.

The copy importer supports bounded PNG/JPEG, WAV/FLAC/MP3/AAC-LC ADTS/Ogg Opus audio, immutable audio-stream manifests and legacy static GLB content.
Audio stream updates still require all referenced segments to be imported and
validated; chunk hashes are dependencies rather than mutable scene bindings.
Textures fully decode during preparation and preserve dimensions; atlas layout
changes require separate authoring. Textures additionally require 8-bit channels,
at most 16 MiB encoded, 4096 pixels per axis and 4,194,304 total pixels.
Indexed or skinned mesh references require a
character recipe rather than an opaque content swap.

Character recipes use explicit aliases to source clips (or `source:null` for a
rest pose), with `looped` flags and optional `autoplay`. Their bindings are
`{"kind":"character","scene":"scenes/main.scene.json","root_id":"UUID"}`.
The importer reuses ordinary character preparation and fixed-tick resampling.

Current generated joint UUIDs depend on source node indices. Reimport therefore
requires unchanged indices, unique explicit names, hierarchy, active roots,
mesh/skin attachments and ordered joint palettes. Empty/duplicate/synthesized
names are conservatively rejected on changed sources. Geometry, materials, rest
poses, inverse binds and selected clip samples may change. Reordered/renamed rigs
need an explicit future mapping workflow; labels are not inferred identities.

Prefab sources and linked expansions appear in the dependency graph. This
version refuses to edit linked prefab members because doing so would bypass
prefab override/rebase ownership. It does not propagate through templates or add
nested prefabs. Use existing prefab operations for those changes.

## Publication, retries and undo

A recipe is stored at `asset-sources/*.asset.json`, with format
`engine-asset-recipe`, version 1. Scenes and recipes publish together through the
mixed `apply_content` project transaction. The exact-byte read set includes every
discovered authored document, even unchanged documents. The inventory hash also
catches newly created dependencies that were absent at preparation.

Apply first installs a verified immutable blob, then publishes the durable group
decision. A precommit rejection can leave an unreachable content blob; it cannot
leave a partially adopted mutable recipe/scene group. Old immutable blobs remain
available for undo and other consumers. Cooperating operations observe complete
groups; raw filesystem readers retain the existing transaction visibility limits.

Repeat an uncertain apply with the same request ID and payload. The receipt binds
the outer request and reviewed hash, so an identical retry returns the original
receipt even after a later undo or source edit. A changed payload with that ID is
rejected. Use `engine transact` status/recover/undo for the returned transaction;
recovery verifies archived bytes and does not rerun importers. Grouped undo restores
both recipe baseline and scene content under current guards.

Limits: 64 guarded documents, 256 bindings/recipe, 32 MiB source assets, 8 MiB
recipe/scene documents, 64 MiB combined transaction snapshots, 1 MiB API requests,
8 MiB preparation reports and 128 KiB transaction receipts. Discovery additionally
bounds directory depth/entries and reference count, rejecting ambiguous aliases
and unignored symlinks. The same counts, path rules and world validation run before
preparation reports readiness. This conservative inventory is intended for small
projects; a paged indexed graph is future work.

## Verification

```sh
cargo test -p engine_assets --lib texture_inspect --locked
cargo test -p engine_cli --lib --locked transaction::
cargo test -p engine_cli --lib --locked asset_pipeline::
cargo test -p engine_cli --test it --locked -- asset_pipeline:: asset_character_reimport::
python3 scripts/check-asset-reimport.py --game action-game --output test-results/NEW_SIGNAL_DIRECTORY
python3 scripts/check-declared-assets.py --output test-results/NEW_DECLARED_ASSETS_DIRECTORY
python3 scripts/check-asset-reimport.py --game tactics-game --output test-results/NEW_TACTICS_DIRECTORY --export
```

The Rust checks exercise shared transports, static admission, local overrides,
conflicts, source/inventory guards, ownership, retries, undo and durable recovery.
The game harness separately records real source changes, preserved authored work,
scenario results and requested exports. Inspect each report's scope before making
a browser, GPU or gameplay claim. The checked-in
[acceptance record](../evidence/asset-pipeline-acceptance.json) separates native tests,
compiled game proofs and real browser observations. It predates plugin dependency
declarations; its separate Tactics configuration repair remains historical evidence.
