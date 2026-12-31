# Shared resource loading and lifetime

Browser fetches and native decode workers share
`engine_assets::resource_loading::ResourceLedger`. It owns immutable content
identities, complete owner read sets, reservations, cancellation generations and
cache eviction decisions. It has no gameplay, filesystem or device dependencies.
Resource work never advances simulation or becomes checkpoint authority.

## Ownership and admission

`own(owner, requests, priority)` atomically replaces an owner's complete read set.
A request contains a SHA-256 content ID and maximum encoded/decoded bytes. An
existing ID cannot change its reservation while retained. Owners share a single
load and payload; releasing one owner cannot cancel another owner's request.
Lower numerical priorities start first. Declaration order is not execution order.

`reserve_next()` returns a unique ticket only after reserving both byte budgets
and a worker slot. A host must reconcile `retained()` with its actual caches
before starting the returned work. `settle(ticket, result)` publishes only a
matching, still-owned ticket whose output fits its reservation. Its Boolean
result is authoritative: discard a rejected payload. Decoder failures become
visible failed entries; `retry(id)` is explicit, not an every-frame retry loop.

Releasing the final owner cancels loading logically. The reservation and worker
slot remain occupied until the producer settles, even if cancellation is slow or
ignored by the underlying I/O. Reacquiring that ID waits for the old producer,
then issues a fresh ticket. Late or duplicate completions cannot resurrect data
or release a newer ticket's reservation. `clear()` follows the same rule.

Ready unowned entries are evicted least-recently-owned first under pressure.
`trim()` explicitly removes all unowned nonloading entries. Active/candidate pins
are never sacrificed to make a budget fit. An oversized complete owner set can
be partially warmed; a required admission must report insufficient capacity,
not activate an incomplete scene. Limits are 4,096 entries, 128 owners, 1–8
workers and JavaScript-safe ticket serials. Status reports separate resident and
reserved encoded/decoded bytes, failures, owners and cancellation in flight.

## Browser host

Studio and the standalone player inject `WasmResourceLedger` into
`WorldAssetPreloader`. Warm plans and each foreground reader have independent
owners. Foreground reads share ongoing downloads; cancelling a warm plan leaves
those readers alive. A blocked foreground reader can release optional warm pins.
The host verifies hashes and streamed byte limits before settlement. Material
program textures extend the same bounded owner read set.

The shipped defaults retain at most 64 MiB of encoded bytes, reserve at most
32 MiB per response, and run two readers. Render staging retains its existing
active/candidate GPU references and subsystem budgets. Web Audio keeps its
separate decoded clip/voice limits. This ledger does **not** consolidate GPU,
Web Audio, font or streamed world-page allocations into one browser memory pool.
The optional JS-only preloader path remains for older/custom hosts; it does not
claim to use the Rust ledger. See [world preloading](worlds.md#background-render-asset-preloading).

## Native host

Native startup still verifies every package payload and supported content. It
retains documents and audio metadata rather than all asset bytes/PCM. Later
worker reads recheck the original packaged size and hash, including rejection of
symlinks and changed files. Startup verification is synchronous; this is not
lazy trust of unverified package files.

The native resource service reserves 64 MiB encoded and 512 MiB decoded across
two workers. File reads, GLB/image decoding and clip decoding run off the device
thread. Conservative per-request decoded reservations are 256 MiB for a mesh,
64 MiB for an image and 1 MiB for a material program. Audio requests reserve
the decoded PCM each clip or stream segment keeps, `frames × channels × 2` or
`× 4` bytes by source depth at the source rate (see [native residency](../reference/audio.md#native-and-mobile-residency));
stream manifests reserve their bounded metadata. Completed
work is charged at retained CPU/GPU/PCM size; encoded source bytes are released.
Existing renderer and audio limits still apply and can reject a candidate below
the outer service budget. A cache budget is not a process RSS measurement:
decoder temporaries, driver allocations and transient device voice references
have their own bounds.

Active and prepared candidate owners include registered typed asset references,
rendered dependencies, particle/trail references, material textures and resolved
mixer voices. One-hop world hints warm render assets while gameplay continues.
On actual travel, optional hints release ownership, the active scene remains
pinned and visible, and simulation waits for complete candidate device admission.
A successful swap resets device audio/input, promotes the candidate, trims
unowned resources, and starts the next hint plan. Shared IDs remain resident;
scene-specific assets may decode again after explicit trimming.

Save loading uses the same candidate path and pauses on success. Failed manual
loads or transitions retain the source world. Escape cancels pending travel or
save loading; it does not undo simulation writes that introduced a new active
asset. Active resource admission waits before further stepping/rendering. No
catch-up simulation ticks accumulate during admission. Pending host jobs are
never saved: restoring a save reconstructs ownership from the validated runtime.
An in-flight world transition must first commit or cancel before saving.

Native desktop stream lookahead uses a separate `audio-output` owner, so ordinary
late segment delivery never holds simulation ticks. Startup and prepared
world/save candidates also pin their initial stream windows until admission.
Logical and callback references protect shared PCM; stale window workers retain
reservations until settlement. Explicit trimming removes unowned stream chunks. A rolling segment rejected
only for audio capacity is retried when actual callback/cache residency plus
queued/in-flight reservations leaves room; codec/hash failures remain failed.
See [native streaming](../reference/audio.md#native-desktop-streaming) for output and evidence
bounds. Mobile hosts retain their existing clip-only audio admission.

### Budgeted device transfers

Native image mip preparation (both color/data encodings), environment analysis
and mesh bounds run on decode workers. The renderer then keeps one private
pending import. It transfers whole image rows and aligned vertex/index ranges;
a partial mesh or texture is never discoverable or drawable as a live asset.
Completion publishes the entire asset atomically. Cancellation drops staged
handles and preserves any previous live entry. Cache limits are checked before
staging and again at publication. The resource ticket keeps its reservation
until publication or cancellation settles, so CPU completion cannot free its
budget early.

Each native host turn transfers at most **2 MiB**, in at most **32 steps** of
at most **256 KiB** each. Between steps it yields after a **2 ms soft target**.
Allocation and final publication count as steps even when they transfer no bytes.
GPU allocation, final binding creation and material compilation remain
nonpreemptible device-thread work; these limits do not guarantee a 2 ms wall-clock
maximum or eliminate the earlier recorded 28 ms device-admission spike.
The old scene remains drawable during travel; optional warm loading runs while
simulation plays, while required prepared travel/save admission retains its
existing simulation pause and source guards.

`SceneRenderer::begin_mesh_upload` / `begin_texture_upload` accept worker-prepared
data. `advance_upload(byte_budget)` performs one allocation, transfer or final
publication; its receipt reports bytes and optional completion metadata. A step
budget must be 16 KiB–2 MiB so even a maximum-width texture row fits.
`cancel_upload()` discards the partial import. Only one import can be pending per
renderer. Existing synchronous import APIs drain this same path before returning.
The Wasm adapter exposes the incremental API too, with synchronous CPU decoding;
shipped browser loading still uses its existing synchronous admission flow.

Reports include transfer turns, total/max bytes per turn, maximum transfer-turn
time, overall maximum admission time and partial-upload cancellation count.
These are device observations outside saves. Cancellation is cooperative between
bounded operations; teardown joins every worker instead of detaching it.
These contracts do not promise seamless streaming or zero-frame stalls.

## Native terrain and tile pages

The native player delivers immutable `terrain_page` and `tile_chunk` assets through
`native::PageLoader`, using the shared ownership ledger. A separate pool allows
two workers with 8 MiB encoded and 8 MiB decoded reservations. One complete
selection is limited to 512 pages and 8 MiB; individual tile pages remain bounded
to 64 KiB and terrain pages to 2 MiB. These are delivery budgets, separate from
render/audio resources and the runtime's saved page caches; they are not process
RSS limits. Dormant page references are not decoded by the render resource pool.

The host captures the shared runtime's original page plan, verifies package bytes
on each read, and prepares the complete candidate through `chunk_page_candidate`.
Physics, residency, saved terrain edits and generated-child lifetime stay in the
shared runtime. Geometry and device assets must pass admission before publication.
Prepared-world tickets and save candidates retain their original guards. Package
startup still validates every dormant page against its owning manifest.

Missing required pages hold simulation ticks while the old scene remains drawable;
this is not seamless movement across unloaded boundaries. Ordinary admission
preserves held input, queued UI input, focus and device voice phase. Cancellation
discards the candidate and signals workers, retaining reservations until they
settle. Cancelling or failing an active page request pauses it; explicit resume
retries. Initial page admission remains synchronous before opening the window.
The loader releases delivery bytes once the validated runtime candidate owns its
saved cache; late worker results cannot publish an obsolete selection.

`python3 scripts/check-native-pages.py --output test-results/native-pages-new`
builds the existing SDK targets and exercises traversal, cancellation, terrain
editing, eviction, return and native disk-save continuation in a small fixture.
It also compares six complete native/Wasm saved states and eight continuation
ticks per state while drawing terrain and tiles on WebGPU and WebGL.
`--headless` explicitly omits native window/device acceptance; `--skip-build` is
for iteration only. See the recorded scope.

## Verification

For a quick check without a display, prepare the three-scene package and
run CPU admission in the real native player.

```sh
python3 scripts/check-resource-loading.py --content-only --output test-results/resource-content-new
```

This builds the native player and the fixture with matching SDK features.
The report records the catalog, `content.content_admission: "passed"`,
`content.device_admission: "not_run"` and `window_tested: false`. It skips
the CLI and web builds, device creation, travel and save tests. Use the
full check below for those paths.

```sh
cargo test -p engine_assets --test it --locked -- resource_loading::
cargo test -p engine_desktop --features native --lib --locked
cargo clippy -p engine_desktop --features native,shell --all-targets --locked -- -D warnings
python3 scripts/check-resource-loading.py --output test-results/resource-loading-new
```

The helper builds matching CLI/Wasm and native artifacts, prepares a small
three-scene fixture, opens a native GPU/audio window, repeats travel, cancels a
prepared transition, saves/loads and resumes. It asserts shared resources load
once, repeated scene residency is stable, and every recorded budget is respected.
The browser proof replays the complete native authoritative states on WebGPU and
WebGL and injects delayed/corrupt responses through the actual Wasm ledger.
Ledger tests separately cover pinned budget exhaustion, late/duplicate tickets,
explicit retries, atomic ownership errors and repeated three-scene ownership.
The browser helper also uploads a procedural 1024² image and a 40,401-vertex grid
through the shared renderer on both backends. It checks multi-turn byte bounds,
partial cancellation, preservation of an existing asset, staged/synchronous
metadata and pixels, and an unchanged simulation checkpoint. Timings separate
staged device work, same-path unbudgeted device work, and synchronous decode plus
upload; they are browser measurements, not native window performance evidence.

Use `--skip-build` only for iteration; it explicitly does not establish freshness.
The helper reuses SDK caches, creates no game project, reaps child process groups
and calls proof cleanup in `finally`. It retains reports, packages and saves.
Follow [build storage discipline](../guides/build-storage.md); the 8 GiB SDK maintenance
trigger still applies. Device evidence is scoped to the recorded build and OS,
not Windows execution, audible speakers, pixel identity or memory benchmarking.

The original acceptance record and
GPU upload follow-up retain their earlier browser,
unit and blocked native attempts. The completed macOS closeout
adds current native presentation, staged transfer bounds, three-scene ownership,
cancellation, exact Wasm continuation and packaged save/relaunch. Large-asset
partial-upload cancellation and pixel equality remain browser checks; these
results do not establish a native frame-time speedup.

Native textures now retain an immutable CPU base-level copy for UI image painting.
That copy is charged with resident GPU bytes at settlement and released when the
last resource owner disappears. It shares the existing texture reservation; no
second decoder or unowned image cache is introduced.

Static and skinned GLB files may embed `image/ktx2` images beside PNG and JPEG.
They must be BC7 or BC1, with sides that are multiples of four and a complete mip
pyramid, since compressed levels are uploaded as authored. Base color and emissive
images must be sRGB, and normal, metallic-roughness and occlusion images UNORM, so
one image cannot serve both. Adapters without BC support decode them to RGBA8 when
the upload begins, on the host thread, and are charged the decoded size.
