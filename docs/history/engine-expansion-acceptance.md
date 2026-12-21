# Engine capability expansion acceptance

This record covers the October 15, 2026 capability expansion. Work used SDK
fixtures, existing engine examples and controlled browser/device checks. No new
game was built. Bounds below are part of the public contracts; this is not a
production-scale, physical-mobile or external-hosting certification.

| Capability | Implemented contract | Recorded evidence |
| --- | --- | --- |
| Network replication | Exact acknowledged deltas, bounded remote interpolation, private fields/resources and interest filtering | Native/Wasm protocol and view comparisons; authenticated browser clients |
| Internet ingress and hit history | Same-origin authenticated HTTPS proxy ingress; historical box/sphere hit queries | Local verified TLS proxy and exact native/Wasm lag-query results |
| Network world travel | Continuous authority clock, prepared projections and connected-peer readiness barrier | Native/Wasm campaign continuation; WebGPU/WebGL travel |
| Large terrain | Four texture layers, geometric detail transitions, deformation/cut/fill and immutable height pages | Exact native/Wasm saved edits/residency; both GPU backends |
| Mesh detail | Bounded static edge-collapse preparation, streamed detail and complementary distance dithering | Guarded public preparation/export; native/Wasm; both GPU backends |
| Unloaded regions | Explicit typed offscreen models, saved cadence and entry flush | Exact native/Wasm world continuation |
| Physical characters | Arbitrary-up capsules, capped mass-aware pushes, contact-gated ragdoll assistance, recovery selection and bone fitting | Physics regression, public preparation and exact native/Wasm fixtures |
| Lighting/transparency | Four-sample rectangular emitters and bounded weighted transparent composition | Shader translation and actual WebGPU/WebGL counterfactuals |
| Character animation | Reviewed anatomical retarget calibration, sprite bone preparation and full XYZ root rotation | Guarded publication, native/Wasm and real rig/picking/save checks |
| Audio | MP3, AAC-LC ADTS and Ogg Opus; imported impulses, rectangular room reverb and short-clip independent speed | Exact simulation continuation, bounded codec PCM comparisons and real OfflineAudioContext measurements |
| Vehicles | Gears/clutch/differentials, saved wheel dynamics and swept wheel-volume suspension queries | Exact native/Wasm save continuation and physics regressions |
| Polygon platformer navigation | Explicit slope-face identity, geometric clearance, physical following and guarded preparation | Native/Wasm walk/jump/save fixtures and public authoring checks |
| Cloud progress | Authenticated account/game slots, compare-and-swap transfers, tombstones and durable retries | Rust persistence/HTTP tests; real Chromium/WebKit HTTPS and IndexedDB controls |
| Cross-system streaming | Private host page admission, generated-child visibility, authenticated mesh residency through travel | Exact native/Wasm page guards; real WebGPU/WebGL two-peer fixture |

The detailed contracts and limits are linked from [implementation status](implementation-status.md)
and [the code map](code-map.md). Reproduction commands and prerequisites live in
[the scripts guide](../../scripts/README.md). Individual milestone evaluations and
artifact inventories are retained under `.autonomous/engine-capability-expansion-4/`;
raw JSON, screenshots, saves and logs live under ignored `test-results/expansion4-*`.
Each receipt describes its recorded build. Earlier device proofs do not establish
that every feature was re-executed on the final binary.

## Boundaries that remain explicit

- Multiplayer supports at most eight peers. Full-checkpoint prediction is
  single-scene; private world views do not predict gameplay, audio or UI. Hosting,
  token issuance, matchmaking and relay/WebSocket services remain host concerns.
- Terrain is a bounded heightfield. Mesh simplification is static and preserves
  declared seams; it is not a general skinned-mesh optimizer.
- Ragdoll assistance is capped contact-based correction, not anatomical muscle
  simulation. Wheel shapes query suspension contacts, not independent tire bodies.
- Weighted transparency and sampled area lighting are approximations with
  documented budgets. Renderer observations never become simulation authority.
- Compressed audio is mono/stereo within explicit containers and decode limits;
  MP4/M4A is unsupported. Independent time stretching is limited to short effects,
  not streamed music. Device PCM is tested within tolerances, not bit-identical.
- Cloud synchronization transfers durable progress through explicit reviewed
  actions. It never merges arbitrary data, migrates exact checkpoints or silently
  starts a game. Public deployment and Windows native execution are not established
  by local macOS/Chromium/WebKit checks.

## Final integration results

The serial workspace run passed 1,616 tests with four deliberately ignored and
one stale particle dependency assertion. That assertion was updated to verify
both mesh and texture declarations; its three-test target then passed. There are
1,617 distinct passing cases after this correction, with no unresolved failures.
The original failed log is retained; a second complete suite run is not claimed.
All 35 browser-host checks, 15 storage-lifecycle checks, formatting and workspace,
release-Wasm and native-shell Clippy passed. Matching CLI/release Wasm artifacts
were rebuilt and their hashes recorded.

The final network page fixture passed exact native/Wasm comparison. Stock public
Wasm private-view clients passed authenticated asset downloads, overlapping
foreground/detail requests, fallback/picking, terrain admission and two-peer
world travel on actual WebGPU and WebGL. The final macOS package rendered, saved,
exited, relaunched on a different local origin and restored exact complete state;
it also rejected a corrupt payload. Earlier native attempts timed out while the
WebView remained hidden; those failures remain alongside the later visible pass.
The native check requires an interactive, visible desktop session.

Storage peaked during broad test linking. Cleaning the completed dev/test profile
removed 27.4 GiB; rebuilding only the required final artifacts left the SDK target
at 5.3 GiB, retained evidence at 2.8 GiB and approximately 523 GiB free. Both desktop
proofs removed their 274 MiB shell caches in `finally`, including the failed run.
Offline cleanup plans are empty. Sources, packages, saves and logs were retained.
The cleanup helper now explicitly supports owned manifestless desktop fixtures
without accepting game targets or publication trees.

The aggregate machine-readable receipt is
`test-results/expansion4-final-acceptance.json`; final native results are in
`test-results/expansion4-desktop-visible-final/report.json` and GPU receipts in
`test-results/expansion4-network-assets-browser-final/`. Individual subsystem
proofs remain tied to the earlier milestone builds listed in the artifact index.
