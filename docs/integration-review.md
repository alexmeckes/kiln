# World and multiplayer integration review

This review follows PR #1's world preparation, authoritative peer readiness,
source-page admission, checkpoint restoration and unloading paths. It uses an
engine-only fixture, not a new game. Primary owners are
`engine_runtime/src/session_preload.rs`, `session.rs`, and `network/{world,pages,view_client}.rs`,
with the shipped `web/player-runtime.js` byte preloader.

## Corrected preload contract

Terrain streaming introduced `terrain_page` asset declarations, but world preload
hints excluded only audio and tile pages. A destination with paged terrain thus
emitted unsupported data into the browser's render-only preload plan. The browser
rejects the entire plan, including otherwise valid textures. Source pages also
must not be fetched speculatively from the complete terrain manifest.

Hints now explicitly include only meshes, textures and material programs. Terrain
and tile source pages remain behind their separate original-state/epoch guarded
admission. A focused session regression adds all excluded kinds beside a valid
texture; before the fix it observed two hints instead of one. Reading the hints
must preserve session epoch, snapshots and save checksums.

The world-save guide also incorrectly stated that unloaded scenes could never be
archived. It now distinguishes opt-in scene/layer archives from ordinary unloads.

## Corrected preload startup race

The first real-browser run downloaded the destination texture twice: `start()`
deferred all workers to a promise turn, so an immediate foreground `read()` saw
neither cached bytes nor an in-flight request. It started a second download before
the speculative worker published its request. The older host check yielded a
browser turn first and missed this sequence.

Workers now publish their initial requests synchronously when there are no old
readers. Replacement plans still wait for canceled readers holding reservations,
preserving the existing memory bound. The host regression issues its foreground
read immediately; both browser runs require exactly one fetch per texture.

## Combined fixture

`engine_runtime/examples/network_lifecycle.rs` shares its native and Wasm probe
with the `network_lifecycle` integration test. The browser drives separate Rust
stages, with real HTTP asset fetching between them:

1. Start two private-view peers on a single resident terrain page. Read the
   destination preload hint without changing authoritative state, and share its
   texture download with a foreground reader.
2. Cancel one preparation, retry, and reject the canceled page plan and incomplete
   page delivery. Freeze authority until current pages and both peers are ready.
   Reconnect one ready peer and require its new generation to acknowledge again.
3. Activate without advancing the simulation clock. Reject obsolete input and a
   delayed source frame; verify only destination terrain and its collider remain.
4. Apply input, serialize the complete session save, and restore into an explicit
   new network session. Reject an old-session packet. Compare complete saves on
   subsequent ticks, including solver state and session resources.
5. Preload the return texture under a one-asset cache budget, evicting the obsolete
   texture. Return both original and restored sessions, resume owned input, and
   compare complete saves. Verify destination terrain bytes and colliders have
   unloaded, then clear browser preload storage and reservations.

Run the focused native checks first:

```sh
cargo test -p engine_runtime --test sessions --test network_world --test network_pages --test network_lifecycle --locked
node scripts/check-network-lifecycle.mjs test-results/NEW_DIRECTORY
```

The browser command uses installed Playwright Chromium/WebKit and pinned local
wasm-bindgen. It reuses the SDK target, never copies it, and stops owned browser
and HTTP-server processes in `finally`. Output includes the native tape, each
browser's exact Wasm tape, binary hashes, fetched asset IDs and final cache counts.
The script checks at least 12 GiB free before building; inspect the SDK's 8 GiB
maintenance threshold before and after the run.

The fixture runs authority and peer clients within the same process/Wasm module;
its embedded server data is not a deployable private-client bundle. Real HTTP is
used for asset bytes only. This does not establish multiplayer transport,
authenticated Internet hosting, GPU resource eviction/rendering, desktop behavior,
or exhaustive correctness across all features. Existing dedicated proofs cover
those separate boundaries; GitHub CI is not required by this local review.

## Recorded local acceptance

On October 15, 2026, all 23 focused runtime tests, all 35 host checks, formatting,
and focused runtime Clippy passed. Chromium and WebKit each matched the complete
native lifecycle tape exactly. Each fetched exactly two textures (one per travel
direction), shared the immediate foreground request, and ended with zero resident
bytes, zero reservations and no in-flight requests. The source-page and duplicate
fetch failures were reproduced before their respective fixes.

The passing receipts are retained locally under
`test-results/integration-lifecycle-final/`, with the native/host/format/Clippy
logs alongside it. Earlier failed attempts remain available; generated evidence
and compiler caches are not committed. These receipts describe this reviewed
change, not future builds.
