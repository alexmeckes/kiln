# Durable progress across game updates

Durable progress is a game-owned versioned data model. It carries selected facts
such as completed missions or unlocked abilities into a fresh entry in the
current game. Exact checkpoints and existing `engine-save` / `engine-session-save`
files retain their strict original build and scene compatibility.

A progress save uses `engine-progress-save` version 1, with a stable `game_id`,
game `schema_version`, label, seed, bounded domain `data`, original build/catalog
provenance and a corruption checksum. The envelope is limited to 1 MiB. Parsing
rejects duplicate JSON keys, invalid numeric transport and checksum mismatches.
The checksum is not a publisher signature. A game that registers
[engine durable sections](#engine-durable-sections-and-envelope-version-2) or a
summary hook writes version 2 instead; readers accept both versions.

## Register the game contract

Game Rust code registers one `engine_core::progress::ProgressContract` with its
`EngineBuilder`. The current typed domain has a schema and validator, a capture
function reading `EngineWorld`, and a resume function returning typed
`ProgressResources`. Resource seeds must match registered Rust types and pass
current validators. Engine-owned transport, session and physics resources cannot
be seeded as durable progress.

Declare each supported adjacent migration explicitly with its historical schema,
validator and deterministic transformation. Historical data validates before the
first step; every resulting version validates before the next step. Future
versions, missing steps and invalid intermediate values fail. Migration and
resume callbacks run twice and their canonical results must agree. They are
trusted Rust and must remain deterministic and free of external side effects;
repeating them is an executable consistency check, not a sandbox.

Preparation returns the migrated data, resource seeds, migration step hashes,
bounded field changes and a `preparation_hash`. That hash binds the source save,
current application catalog and prepared result. Reconstruction must supply the
original hash and prepares again before admitting the candidate.

Reconstruction creates a fresh scene or the current world's authored entry with
validated seeds installed before startup. It does not restore old physical state,
old animation transports, an arbitrary old active scene, or an old simulation
clock. Game startup must preserve and apply seeded progress deliberately. Current
scene validation and startup still apply; failures leave the live game intact.

## Engine durable sections and envelope version 2

Engine-owned services (the platform layer is the first) keep durable state that is
not game data, such as ledgers or entitlements. They persist it in **sections** of a
version 2 envelope, captured from the same world in the same call as the game's
data. Version 2 adds two members to the version 1 envelope:

```json
{"format":"engine-progress-save","version":2,"game_id":"games.example","schema_version":3,
 "label":"Autosave","data":{},
 "engine":{"engine.platform@1":{"version":1,"data":{}}},
 "summary":{"progress_key":"1.5e42","caption":"Chapter 12"},
 "provenance":{"application_identity":"...","catalog_hash":"..."},"seed":1,"checksum":"..."}
```

`EngineBuilder::register_durable_section` takes a `DurableSection`: a `name`
matching the host-channel pattern (at most 64 bytes), the `engine.*` resource it
seeds (register that resource first), a section `version` of 1..=32, `max_bytes`,
and the `capture`, `validate`, `migrations` and `seed` callbacks. At most four
sections can be registered; each and all together are limited to 256 KiB
(`MAX_SECTION_BYTES`), which leaves at least 768 KiB of the 1 MiB envelope for game
data. Registration refuses a fifth section, a duplicate name or resource, a bad
name, a version or size outside those bounds, an unregistered or non-`engine.`
resource, and a migration map with a gap or a key at or above `version`. A
registered section is part of the catalog (`durable_sections`); a game without one
keeps its previous catalog hash.

`ProgressContract::with_summary` adds an optional hook returning a
`ProgressSummary`: a `BigNum` `progress_key` for ordering saves and a caption of at
most 64 bytes.

- **Capture.** `Engine::capture_progress` writes version 2 when a section is
  registered or the contract has a summary hook, and otherwise writes version 1
  bytes identical to a build without this feature. It calls the game's capture,
  every section's `capture` (then `validate`) and the summary hook on the same
  world. A section whose serialized JSON exceeds its `max_bytes` fails with
  `progress_section_oversize` and nothing is returned. Capture still needs a
  `ProgressContract`; sections alone never make a game capturable
  (`EngineBuilder::has_progress_contract` lets a plugin check).
- **Digest.** The version 2 checksum covers the version 1 tuple followed by `engine`
  and `summary`.
- **Read.** Version 1 must carry neither member. Version 2 allows at most four
  sections, each `data` bounded like game data, and the 256 KiB limits above.
- **Prepare.** For each section in the save: an unregistered name fails
  `progress_section_unsupported`; a version above the registered one fails
  `progress_section_future_version`. Otherwise the section validates at its saved
  version, runs its adjacent migrations twice (the results must agree, and every
  intermediate version validates within the registered byte bound), and then
  `seed` runs twice and must return canonically equal validated resource values.
  It returns the full initial resource, which is checked against the resource's own registration. Section
  migration steps join `steps` (with a `section` name) and the `preparation_hash`;
  seeds join `resource_seeds`. A section the save lacks leaves its resource at the
  registered default. Seeds bypass the rule that game progress cannot seed
  `engine.*` resources only for the section's own registered resource.
- **No clock values.** Reconstruction restarts the simulation clock, so a section
  carries no tick or boundary values. Its `seed` rebuilds every transient field as
  of tick 0 of the new runtime.

Browser slots, the native desktop store, cloud progress and `engine progress
inspect` and `prepare` accept version 2. `engine progress inspect` output is
unchanged: it does not list sections or the summary, which the checksum covers.

## Example game policies

Signal Run registers `games.signal-run`. Capture is available only in its
campaign; capture from a standalone scene outside a world session is rejected.
Version 2 records the dispatch checkpoint and per-mission clear counts. Resume
starts the current world's dispatch hub with those counts retained, rebuilding
mission, combat and physical state from current content. The current entry must
still provide that hub. Its explicit version 1 migration converts the historical
completed-mission list into clear counts of one.

Lumen Tactics registers `games.lumen-tactics`. Version 2 records a stable authored
mission UUID and the completed mission prefix. Resume resolves that UUID against
the current campaign and restarts the selected mission with fresh turn and unit
state. Its version 1 migration maps the historical numeric level index and
completed count through the frozen version 1 mission ID list. It never interprets
an old index against a reordered current campaign.

Missing missions or reordered sequential content require an explicit game
migration. The current Lumen Tactics policy rejects a completed list that is no
longer the current campaign's prefix; it never silently assigns progress to a
different mission. Both games retain exact same-build checkpoints as a separate
option when exact runtime continuation is wanted.

## Agent operations

Use the shared `Project::progress` operation through CLI, MCP or HTTP:

```sh
engine progress --project ROOT --request request.json
```

MCP exposes `engine_progress` with a `request` object. HTTP accepts the same
request body at `POST /api/progress`. `engine schema` and project capabilities
publish the request schema and limits. Manifest-backed projects require an
already fresh selected build. These operations never build or select one,
recover pending transactions, write save slots, or change the running player.

Start by observing the target source and contract:

```json
{"action":"catalog","path":"scenes/hub.scene.json"}
```

The response includes `supported`, `catalog`, `source`, `build` and `guards`.
World roots are detected automatically. `guards.documents` contains the complete
consumed read set keyed by scene UUID; `validation_catalog` identifies the model
registry, while `runtime_catalog` hashes the complete application catalog,
including compiled identity. Retain the returned guards unchanged.

The available operations are:

| Action | Additional request fields | Result |
| --- | --- | --- |
| `catalog` | None | Current game save contract and original source guards; no startup |
| `inspect` | `save_json` | Envelope/provenance and advisory compatibility; no migration or startup |
| `prepare` | `guards`, `save_json` | `preparation`: validated migration steps, changes, data, seeds and preparation hash; no startup |
| `verify` | `guards`, `save_json`, `preparation_hash`; optional `ticks`, `actions` | Isolated current-game reconstruction and `verification` with recaptured progress and state hash |
| `capture` | `guards`; optional `ticks`, `actions`, `seed`, `label` | Isolated fresh play and `capture` with a progress envelope and state hash |

`save_json` contains the original JSON text as a string. Keeping it as text
preserves duplicate-key detection; do not parse it into a permissive object and
then claim the original bytes were validated. `prepare` and `verify` accept the
same source text. Verify supplies the `preparation.preparation_hash` returned by
preparation and the original source guards, rather than replacing either after a
conflict.

`capture` and `verify` use the existing native scenario stepping and transition
admission rules. `actions` is a per-tick array of input states, for example:

```json
[{"actions":{"move_x":1}},{"actions":{}},{"actions":{"jump":1}}]
```

The actual action names come from the selected game catalog. Omitted frames use
empty input. Experiments allow at most 100,000 ticks, with no more action frames
than ticks (10,000 over HTTP, matching `transport_limits.simulation_ticks`; HTTP
refuses more with `tick_limit`). A request must still fit the 4 MiB request limit,
so omit trailing empty frames. Capture defaults to zero ticks, seed 1 and label `Progress`. Verify
uses the save's seed. Both return `passed`, `save_json`, `state_hash`, actual tick
and requested tick count inside their named result field. Check `passed` as well
as transport `ok`. Full checkpoints are not included.

All source locks are released before migration, resume, startup, capture or tick
callbacks. Native game code remains trusted and can block; these operations do
not add debugger-style external deadlines. A capture or verify plays at the
worker's tick rate, so a 100,000-tick call can take tens of minutes on a loaded
host, and over MCP it holds the MCP session for that time (an MCP client's tool
timeout may give up while the worker keeps running). Successful output is capped at 4 MiB;
errors are capped at 64 KiB with original byte count and digest when truncated.
The request limit is 4 MiB and each embedded progress envelope remains limited
to 1 MiB.

## Conflict and failure behavior

A changed member scene, changed validation catalog, changed executable identity,
or incomplete world read set yields `progress_conflict` before game startup.
A preparation hash mismatch yields `progress_preparation_conflict`. Re-observe
and reconsider the import; never silently substitute new guards. A stale build
returns `build_not_fresh` without compilation or publication.

Inspection reports compatibility conservatively: matching schema numbers still
require current domain validation, and an older schema requires successful
preparation. Unsupported games, future versions, unknown migration steps,
malformed data, faults and rejected candidates remain explicit errors. The
original save text and source documents are preserved.

Save-slot persistence and a live player import are separate host actions. A
migration preview does not consent to overwriting the original record. Keep an
original backup and use the storage adapter's expected revision when publishing
updated progress. A reconstructed runtime begins a new run; its state must never
be presented as exact continuation of an old checkpoint.

## Browser and desktop slots

The mobile hosts and the native desktop player restore progress at launch without a panel,
from the same `auto` and `previous` slots. See
[saves across updates](../guides/mobile-exports.md#saves-across-updates) for the Android restore order.
The mobile hosts save on their own cadence beside an exact save and restore scene packages
only. The desktop player saves only when the game raises `host.save_progress`, restores scene
and world packages, and never restores an exact save by itself; see
[durable progress on the desktop](../guides/native-player.md#durable-progress) for its save
rules, flags and report.

Studio and the standalone player share `ProgressPanel` and `ProgressSlots`.
Inspect a named slot before saving or loading it. An empty slot has an explicit
null revision; an existing slot has the SHA256 of its exact JSON bytes. A write
or delete supplies that original revision. IndexedDB compares and publishes in
one write transaction; the native store holds its file lock across the comparison
and replacement. A conflicting writer requires another explicit inspection.

Progress uses a dedicated game-ID namespace within the current project/app scope.
Scene UUIDs, world revisions and build hashes do not form its storage identity.
Web storage is still origin-scoped. Desktop storage uses the stable application
ID, so changing the shell's loopback port or moving the package does not change
the save location. Exact checkpoint slots remain separate. On the native desktop
player, games can also trigger named exact checkpoint saves (`host.save`) and write
bounded auxiliary JSON documents such as run logs or settings (`host.write_document`,
stored under `<data_dir>/documents/<name>.json`, separate from checkpoint and
progress slots). Nothing reads a document back into the game: a record that must
return belongs in the progress contract. See [game-raised desktop host requests](../guides/native-player.md#game-raised-desktop-host-requests).

Loading rechecks the observed slot revision and runtime owner, supplies the
reviewed preparation hash, admits candidate assets and a first draw, then swaps
the active runtime and pauses. Validation, asset, drawing or superseded-operation
failures retain the previous owner. Loading and migration do not publish a new
save; Save progress is a separate guarded action. The shared panel also offers [guarded cloud synchronization](cloud-progress.md)
with explicit two-sided review. It does not add arbitrary progress-file upload/download.

## Verification

```sh
cargo test -p engine_core --test progress --test progress_sections --locked
cargo test -p engine_cli --test it --locked -- progress::
node crates/engine_core/examples/verify_progress.mjs
node scripts/check-progress-storage.mjs
node scripts/check-progress-admission.mjs
node scripts/check-progress-storage-browser.mjs test-results/NEW_BROWSER_DIRECTORY
cargo test -p engine_desktop --features native --lib --locked -- progress
python3 scripts/browser/check-native-progress.py --output test-results/NEW_DESKTOP_DIRECTORY
python3 scripts/check-progress-upgrade.py --game action-game --output test-results/NEW_SIGNAL_DIRECTORY
python3 scripts/check-progress-upgrade.py --game tactics-game --output test-results/NEW_TACTICS_DIRECTORY
```

CLI tests cover shared transport observations, migration without startup, locks
released before game callbacks, complete world source guards, bounded capture,
preparation conflicts, malformed/checksum failures, and read-only handling of
stale builds and pending recovery. Cross-release gameplay and browser storage
acceptance require their separate retained evidence; passing these interface
checks alone does not establish those behaviors.

The two game upgrade checks compile explicit schema-1 fixture releases and the
current schema-2 contracts in isolated projects. They run the public campaign
scenario assertions, compare independent native/Wasm saves and migration
receipts, reconstruct the current entry, and compare 12 idle ticks afterward.
They also reject old exact checkpoints, stale guards, corrupt saves and missing
game checkpoints while retaining the original save. These are compiled fixture
releases, not historical published games or arbitrary mid-combat migration.
`--reuse` may recreate a marked scratch fixture while retaining its own Cargo
cache; never share that cache with another project or the SDK.

Acceptance evidence records the two-release
proofs, browser/storage checks, actual Studio/player saves, and remaining limits.
