# Decal scratch and receiver lookup

This renderer optimization removes repeated work without a timing profile. It
preserves the [decal contract](../reference/effects-expansion.md#surface-decals), including
source validation, input/output budgets, draw ordering and saved-state ownership.

Clipping uses two fixed scratch arrays reused across every triangle and projector
in a view. A triangle clipped against six half-planes can emit at most
`3 × 2^6 = 192` vertices: each plane emits at most two vertices per input vertex.
This conservative storage bound does not rely on floating-point intersections
remaining perfectly convex or avoiding duplicated boundary points. The existing
arithmetic and vertex emission order are unchanged. Scratch initializes lazily
for the first visible decal; only its logical lengths change afterward.

Receiver lookup indexes only the at-most-64 requested receiver IDs, then scans
entities once, stopping when every ID has been found. It preserves first-match
semantics, original projector order and missing-receiver errors. This changes
repeated `O(decals × entities)` search to `O(entities × log(distinct receivers))`
plus bounded setup/lookups. No-decal views allocate no heap storage for the lookup and do not initialize clipping scratch.
The view also reuses one triangle-input vector across projectors. Scratch stays
local to the draw, so errors and world changes cannot retain stale references or
geometry; there is no persistent scene cache to invalidate.

## Recorded work reduction — 2026-10-31

The 10,006-case clipping oracle measured 54,795 temporary heap allocation calls
and 2,836,728 requested bytes before, versus zero after, with exact vertex bits.
The 2,048-receiver/64-projector search test reduced entity visits from 129,056 to
2,048 with identical selected references.

In the complete 512-receiver/64-decal fixture, all 172 native frame hashes matched
the baseline. Receiver lookup visits fell from 34,848 to 576 per view. Visible
cases fell from 7,046–7,302 Rust allocation calls to 5,974 (15–18% fewer), and
requested bytes decreased by approximately 98–122 KiB. Hidden decals instead
added 13 calls and 4,584 requested bytes for the bounded index. These are Rust
allocation-traffic counts, not live memory or driver allocations; no FPS or
latency improvement is claimed. See the [acceptance record](../evidence/decal-work-acceptance.json).

`capabilities_json().effects_expansion.receiver_lookup_entity_visits` counts
entity entries inspected while resolving requested IDs for the latest view.
It excludes projector discovery and ordered-map comparisons; it is a work
receipt, not a timing estimate.

## Repeatable checks

```sh
cargo test -p engine_render --features native --test decal_work --locked -j2 -- --nocapture
cargo test -p engine_render --features native --lib --locked -j2
cargo run -p engine_render --features native --example runtime_rendering --locked -j2 -- NEW_NATIVE_DIRECTORY
python3 scripts/check-decal-work.py BASELINE_NATIVE/native.json NEW_NATIVE_DIRECTORY/native.json NEW_REPORT.json --self-test
```

The device-free integration test retains the old clipping algorithm solely as an
oracle. It compares every vertex's floating-point bits for 10,006 cases, including
boundaries, empty/degenerate triangles and small/large coordinates. Thread-local
Rust allocation counting proves the replacement clipping loop allocates zero
heap blocks. Receiver tests compare the old search results and visits, including
duplicate IDs, missing receivers, excessive projectors and empty requests.

The existing renderer fixture adds four cases: 64 clipped, translated, rotated or
hidden decals over 512 receivers. Native acceptance compares all frame hashes and
complete projected scenes against the baseline and checks exact saved pixels.
Visible cases must reduce allocation calls and requested bytes; every decal case
must reduce receiver visits. Hidden decals still validate references, so their
bounded index can add allocation traffic. Five corrupted-report controls exercise
refusal. No timing threshold or FPS claim is involved.

Rebuild Wasm with `CARGO_BUILD_JOBS=2 ./scripts/build-web.sh`, serve the current
native fixture using `scripts/serve-render-capabilities.py --port PORT
--runtime-rendering-dir NEW_NATIVE_DIRECTORY`, and run
`node scripts/check-runtime-rendering.mjs http://127.0.0.1:PORT/runtime-rendering.html NEW_BROWSER_DIRECTORY`.
Both browser backends compare complete native/Wasm decal scenes and work counts,
require visible movement/rotation/hidden counterfactuals, and check restored pixels.
Native direct-draw rejection checks cover missing receivers and excess projectors.

Use the existing SDK cache, stop owned servers/browsers, and remove only completed
fixture/test executables after recording hashes. Keep inputs, reports and captures.
