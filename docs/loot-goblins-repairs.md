# Loot Goblins engine repair ledger

Source: https://claude.ai/artifact/GfugMJgoZG75RMpSiZJQep (reported against 71d1d24).

Encountered observations and code-review hypotheses are tracked separately. Each row records a fix, an existing contract or an explicit verification limit, with evidence. Repairs preserve determinism, guarded authoring and bounded storage. No new game was created.

| Report ID | Finding | Status / evidence |
| --- | --- | --- |
| 1 | Fresh-machine setup | Documented setup and prerequisites: README covers Rust, Node, npm and browser tools; doctor/scaffold prerequisite regressions pass. A separate clean-machine installation was not executed. |
| 2 | Late bindgen prerequisite failure | Verified: bindgen preflight runs before Cargo compilation; doctor reports missing executable. `repair_reliability` passes. |
| 3 | Cargo PATH diagnostics | Implemented: Cargo launch errors include executable, arguments and PATH remediation; toolchain unit tests pass. |
| 4 | Profile accepts scenario response selection | Verified: profiling accepts compact response selection and uses complete internal evidence; 8 profiling tests pass. |
| 5 | Truncated Rust failure diagnostics | Verified: bounded failure identities survive giant assertion diffs; toolchain unit regression passes. |
| 6 | Dev child lifetime | Verified: dev service receives an owning stdin pipe; parent exit closes service and releases port in public fixture. |
| 7 | Stylized lighting guidance | Documented verified shader contract: surface output still passes through lighting/fog/tone mapping; stylized authoring guidance added. |
| 8 | Particle command scaling | Verified native command benchmark: 29.69 → 0.67 ms median for 12 bursts/1,024 live particles; identical checkpoint. 11 particle tests and exact native/Wasm particle continuation pass. |
| 9 | GLB admission | Verified: GLB import uses actual runtime decoder before publication; unsupported extension rejected, supported fixture accepted. |
| 10 | Bloom exposure contract | Documented verified shader contract: bloom extracts before exposure/ACES; threshold and halo guidance added. |
| 11 | Surface validation scaling | Implemented: borrow ordinary surface JSON fields, retaining the typed decoder for malformed shapes. Same-process component admission 3.145 → 2.481 µs; complete-tick results remain noisy. Diagnostic equivalence and model validation tests pass; matching native/Wasm navigation, camera, particle and geometry continuation pass. |
| 12 | Quaternion observation contract | Documented verified transform contract: decomposed q/-q are equivalent; matrix/shortest-arc guidance added without rounding saved state. |
| 13 | HDR particle intensity | Verified: linear RGB 0..64 with alpha 0..1, including mesh emissive projection. 12 particle tests, exact native/Wasm continuation and 34 real browser checks on both backends pass. |
| 14 | UI image tint/text alignment | Verified: bounded RGBA image tint/fade and padded start/center/end text-block alignment. Shared layout and native pixel tests pass; real WebGL/WebGPU pixels, retained tint DOM, native controls/save/relaunch and complete Wasm replay pass. Exact plain/shaped layout conformance and packaged macOS acceptance pass. Padding already existed and is now linked beside text alignment. |
| 15 | Audio command and idle scaling | Verified: immutable admitted source reuse, direct validated state publication and read-only inspect_audio_cue. 21 audio tests pass; six-command dev median 6.439 → 0.119 ms, same mixer-state hash. Exact native/Wasm audio continuation and real native/player/package acceptance pass. |
| 16 | Audio cooldown semantics | Documented verified admission contract: zero cooldown allows same-tick overlap; nonzero cooldown rejects it and preserves decision counters. |
| 17 | Music loop duration contract | Documented verified music contract: equal-length synchronized score layers; independent ambience uses ordinary looped cues. |
| 18 | Offline native audio admission | Verified: doctor checks authored clip durations and unique decoded residency without startup/devices; 8 doctor tests, 20 desktop admission tests and actual native GPU/audio/save/relaunch acceptance pass. |
| 19 | Profile input frame diagnostics | Implemented: malformed profile frames explain the actions envelope. |
| 20 | Scene edits and build freshness | Documented source-freshness guard and supported edit/build/test ordering; validation not bypassed. |
| 21 | Concurrent build invalidation outcomes | Verified: one selected application and complete suite/source observation are pinned before scenarios run. Concurrent test-file, code and guarded scene edits return null passed and outcome:invalidated while both originally admitted cases still pass. Public existing-project proof passes; compact responses and bounded evidence are preserved. |
| 22 | Capture during live reload | Verified: fresh retained-publication debugger/batch captures remain pinned while the authored scene changes. WebGL and WebGPU pass complete native/Wasm snapshots, checkpoints, repeated PNG hashes and deadline/cancellation/budget/mismatch negative controls. |
| 23 | Capture dimensions | Existing dedicated capture canvas supports explicit width/height without editor chrome; discoverable guidance added. |
| 24 | Capture tick accuracy | Existing exact capture verifies state before/after drawing and does not tick; workflow guidance added. |
| 25 | Checkpoint editing and continuation | Documented exact-state preview/save continuation and guarded experiment alternatives; checksum validation preserved. |
| 26 | Scene diagnostic formatting | Implemented: Diagnostic Display and format_diagnostics helper; documented in the agent quickstart and covered by model validation checks. |
| 27 | Profile invalidation outcome | Verified: profile reports invalidated separately from assertion/replay failure; profiling tests pass. |
| 28 | Controlled performance evidence | Verified bounded scale fixtures and controlled paired evidence for particle/audio commands, surfaces, sleeping bodies, navigation/crowds, lifecycle and completed queries. Lifecycle retains 54 byte-identical complete paired checkpoints; query repeats retain 27 result batches and three complete checkpoints. Methods and limits are recorded in docs/performance.md. |
| R1 | Pointer plane parity | Verified: native world-XY projection now requires the same 2D camera mode as web. Real native fixture outside-UI 3D pointer negative control and exact Wasm replay pass; packaged macOS save/relaunch acceptance passes. |
| R2 | Stationary pointer camera movement | Verified with host regression and real browser click/keyboard: camera shift changed x=5 to x=15 without pointer motion; reset retained it. |
| R3 | Player context menu | Verified real right-click: context event prevented and released mouse_buttons empty; host regression passes. |
| R4 | Input validation whitespace | Implemented: missing input diagnostic spaces corrected. |
| R5 | Portable game math | Documented portable scalar-math/libm game math; generated scaffold pins matching dependencies. |
| R6 | Gameplay RNG contract | Verified: portable RandomStream reference draws, JSON continuation and registered-resource native/Wasm checkpoint continuation pass. |
| R7 | Restore validator scheduling | Documented actual callback scheduling in public Rust API and core guide; no validators skipped. |
| R8 | Pointer capabilities documentation | Documented implemented pointer contracts: 2D XY and explicit 3D ray/plane bindings, logical unlocked motion/wheel units and optional browser/native desktop pointer lock. Mobile pointer lock is unsupported; see R1/R26/R27. |
| R9 | Runtime scale benchmarks | Verified repeatable 64/512/2,048-body and completed-query fixtures, 260/1,000-entity surface fixture, character/crowd/navigation workloads and 64/512/2,048-entity lifecycle fixtures. Complete checkpoints and query restore results are retained; costs remain workload-specific. |
| R10 | Performance evidence chronology | Historical timing cohorts now explicitly distinguished by dates/source/workload; no uncontrolled regression claim. |
| R11 | Kinematic sensor pairs | Native regression passes for ordinary kinematic/fixed sensor enter, exit and exact continuation; complete native/Wasm geometry-query snapshots/checkpoints and 100 restored ticks match. |
| R12 | Physics query scaling/filter defaults | Documented verified contract: filtered APIs scan completed poses with sensors excluded by default; legacy ray includes sensors and can self-hit. Explicit exclusions and linear query cost are now called out. Spatial acceleration remains a separate optimization. |
| R13 | Player and Studio launch URLs | Corrected exported index.html URL; connected Studio play-only mode now discovers the entry scene. Host suite passes; real Studio browser with a non-first entry scene selected scenes/entry.scene.json and rendered its four labels. |
| R14 | Seed consistency | Browser fresh-run seed changed to 1, matching native and scenario transports; explicit record/save seeds retained. 41 host checks pass. |
| R15 | Scaffold lockfile | Scaffold seeds Cargo.lock from the tested SDK dependency pins; first metadata resolution reconciles workspace members. Four public reliability regressions pass; offline workspace resolution preserves all 288 SDK registry pins and creates no build cache. |
| R16 | Single toolchain pin | Implemented: CLI tooling derives the selector and generated project pin from root rust-toolchain.toml. |
| R17 | Orthographic follow camera | Implemented: explicit perspective/orthographic projection and bounded vertical extent, preserved through save/restore. Unit regressions, exact native/Wasm continuation, both browser GPU backends and actual native/player/package acceptance pass. |
| R18 | CLI exit status | Verified: CLI failed assertions exit nonzero while preserving structured result; MCP/HTTP transport envelopes unchanged. |
| R19 | First build profile | Verified: implicit first build selects dev; explicit release preserved. |
| R20 | New template discovery | Implemented: new --help exposes scene/game template choices. |
| R21 | Whole-world tick validation | Verified targeted allocation reduction with complete validation retained: validation-only asset-reference traversal avoids discarded owned lists and preserves shared budgets. Isolated 32/512-reference dev medians improve 25.05→19.87 / 405.34→335.10 µs; all four surface workload checkpoints match. Whole-tick improvement is not established; full validation remains an explicit cost. |
| R22 | Lifecycle batching and empty no-op | Verified: empty batches remain immediate no-ops; direct and checked removal share a single original-hierarchy traversal. At 2,048 reverse-chain entities, direct removal improves 1,149–1,534→2.6–3.4 ms and checked removal 1,133→5.5–7.3 ms across quiet paired orders. All 54 complete checkpoint comparisons match; rollback/reference checks remain intact. |
| R23 | Runtime prefab/query ergonomics | Implemented: borrowed model_registry, stable iter and iter_pair APIs; spawn_batch regressions pass. |
| R24 | Visual validation guidance | Added guidance on visibility/activation, valid visual bounds and quarantine; no validation bypass. |
| R25 | Runtime debug draw | Verified: typed persistent debug lines/circles with world/local coordinates, optional depth testing, explicit replacement/clear/destruction and a complete-scene 4,096-segment bound. Model/core/renderer tests, native/Wasm Clippy and 31 actual pixel/state cases on each GPU browser backend pass; native rendering/save replay passes. |
| R26 | 3D pointer ray/plane | Verified: recorded camera rays and explicit world-plane bindings on browser/native desktop. Axis-aligned and oblique raw input mapping matches exactly in native/Wasm. Real pointer/click, stationary-camera and viewport-exit checks pass on WebGL/WebGPU; native and packaged macOS input/save/relaunch checks pass. Legacy XY bindings remain 2D-only. |
| R27 | Portable mouse deltas/wheel | Verified: unlocked motion/wheel uses documented CSS/logical units with reset/re-entry barriers and correct native sign/HiDPI conversion. Optional pointer lock consumes the acquisition gesture, handles refusal/late grants/UI handoff and releases on reset/pause/focus loss. Real WebGL/WebGPU input checks and three native OS grab/release cycles pass, with exact native/Wasm continuation. Physical sensitivity remains device-dependent; mobile lock is unsupported. |
| R28 | Authored environment | Verified: optional RenderPipeline environment authors bounded directional light, ambient, fog, clear color, exposure and shadows; host defaults restore after each draw. 8 model and 78 renderer tests, native/Wasm Clippy, 27 pixel/state checks on each browser backend and actual native GPU/save/relaunch with 26 exact Wasm states pass. |
| R29 | Crowd capacity | Implemented: 128 3D capsule controllers/followers with bounded 127-neighbor replay samples. 100/128-agent movement, JSON saves, 129-agent rejection and complete native/Wasm conformance pass. Sampling omits only neighbors that steering cannot consider; isolated complete dev ticks improve 88.90→26.03 ms for 100 and 138.82→34.75 ms for 128, with a consistent reversed-order repeat. 2D limits unchanged. |
| R30 | Navigation prepared query reuse | PreparedNavigation route/projection tests and native/Wasm equality pass. Added prepared carve API and switched physical carving to it; request validation, tampered-bake rejection and equivalent complete results pass unit tests. Exact native/Wasm and combined navigation expansion conformance pass. |
| R31 | Grid blocked starts | Verified: blocked starts return ordinary empty/no-route results; malformed/out-of-bounds queries still error. 5 grid tests pass. |
| R32 | Particle overflow admission | Verified: try_emit_particles returns false on capacity rejection without modifying existing state; strict API and invalid-data errors retained; exact restore test passes. |
| R33 | Physics writeback/character scaling | Verified targeted writeback/query-frame reductions: skip only bit-identical writeback while retaining full changed-value/world validation. Paired 2,048 sleeping-body ticks improve 69.16→61.74 and 69.85→62.75 ms, with all six workload checkpoints identical. Reusing one no-platform character query frame removes a redundant collider clone/BVH; 64-controller/128-body medians improve 7.09→5.68 and 8.63→5.61 ms with four complete checkpoint matches. Initial immutable observation copies remain part of the contract. |
| R34 | Interpolation across lifecycle changes | Verified: shared native/browser presentation history preserves unrelated interpolation across spawn/destruction and snaps replaced/reparented identities and affected descendants/rigs. Global teleport/load barriers remain. Exact native/Wasm lifecycle poses/matrices at alpha 0/.25/.5/1 and complete saved continuation pass; native fractional captures independently verify poses and projected UI. Server structural epochs retain their documented global network-buffer barrier. |
| R35 | Additional shape primitives | Verified: capsule, cylinder and torus ring meshes with materials, UV0, normals, shadows, decals, lightmaps and triangle picking. Geometry/bounds tests, real WebGL/WebGPU pixels and ring-hole picking, plus native GPU/save/relaunch and exact Wasm replay pass. |
| R36 | Scaffold dependencies/activation | Verified: scaffold adds model/glam/libm dependencies and ActivationPlugin; generated factory fixture passes. |
| R37 | Scaffold Cargo identity fallback | Verified: scaffold factory works with bare Cargo identity fallback hashes; generated factory fixture passes. |
| R38 | Compact scenario input tapes | Verified: bounded logical holds and alternative raw device samples exercise live InputMap wiring in scenarios, profiles and change workers. State holds consume mouse/wheel impulses once. Save continuation independently remaps restored bindings; native/Wasm public fixture and changing-binding unit regression pass. Fixed the Wasm verifier to expand logical holds too; verifier negative controls catch incorrect restored mapping. CLI/MCP/HTTP change regressions pass. |
| R39 | External browser tool dependencies | SDK and external dependency roots tested, including missing/wrong pinned Playwright rejection; shared helpers use loader. |
| R40 | Native offscreen capture | Verified: true native GPU offscreen capture creates no window/surface/event loop, includes shared UI and sampled presentation, and preserves complete state. Six real captures verify odd-width readback, repeated pixels, alpha 0/.5/1 poses/UI, exact Wasm state and fresh-path/dimension negative controls. Camera defaults normalize before admission. Pending travel/unloaded pages are explicitly unsupported in this host. |
| R41 | World UI/anchors/progress | Verified: edge-center anchors, explicit world-target UI roots and four-direction progress fills with optional resource binding. Live reference and restore validation, shared layout and native pixels pass. Real WebGPU/WebGL checks cover three sizes, camera pan, text/fill/track pixels and exact save continuation; native fractional-pose UI captures and complete text/layout conformance pass. |
| R42 | UI numeric formatting/resource projection | Verified readable f32/explicit precision and 32-label shared projection count; native/Wasm HUD and checkpoint continuation pass. |

## Validation checkpoint — 2026-10-20

The first repair batch passed the affected Rust unit/integration targets,
all-target Clippy for the affected crates and native/shell desktop features,
formatting and all 41 browser-host checks. Exact native/Wasm proofs cover
features/RNG/UI, particles, prepared navigation, physical navigation, advanced
traversal/crowds and geometry-query solver continuation. Real UI rendering passed
on WebGL and WebGPU at three viewport sizes. Native player and packaged macOS
GPU/audio-admission/save/relaunch checks passed, including corrupt-package
rejection. This does not claim physical input, audible output or other OS support.

The navigation full-tick fixture is repeatable with
`cargo run -p engine_physics --example navigation_follow_bench --locked`. It uses
1/16 agents, 128 regions and 60 measured ticks, and checks complete save
continuation. Preliminary before/after checkpoints match; timing was collected
while other builds ran and is not a controlled performance claim.

This historical checkpoint preceded the final integration below. Evidence is retained locally under
`test-results/loot-goblins-repairs/`; generated compiler caches are not committed.

The third repair batch also passes 73 renderer tests, 65 physics tests, model
validation checks, affected native/Wasm Clippy, formatting and 41 host checks.
Orthographic camera and HDR particle checks ran on both browser GPU backends;
current native player and packaged macOS acceptance passed. Surface admission and
sleeping-body timings are dev-profile CPU measurements, not release FPS claims.

## Final integration — 2026-10-20

All 70 entries above have a fix or an explicit documented contract/verification
limit. The final integration passes affected Rust targets, native/shell and Wasm
Clippy, formatting and all 42 host checks. Current-source evidence includes 31
pixel/state cases on each browser GPU backend; world UI at three viewport sizes;
real browser pointer lock; exact lifecycle and text continuation; and native Metal
acceptance with 196 frames, 39 complete Wasm replay states, three OS cursor-grab
cycles and six true offscreen captures. Captures preserve ticks and complete state.

The public existing-project proof verifies all three concurrent-source
invalidations and pinned captures on WebGL/WebGPU. Packaged macOS acceptance
verifies GPU presentation, save/relaunch/one-tick continuation and corrupt-package
rejection. Private compiler caches are removed through guarded offline cleanup;
reports, saves, packages, retained publications and the shared SDK CLI remain.

The proof exposed and fixed offscreen camera-default normalization. Harness
attempts that missed the concurrent-edit window, exceeded an existing scenario
bound or hit sandbox loopback restrictions remain in the evidence history; passing
reruns preserve the existing engine limits and original guards. No new game was
created. Clean-machine installation, physical input, audible speaker output,
other operating systems and matching pixels across GPUs remain outside these
measurements. Linear completed-query traversal and complete world validation are
still explicit costs, not silently bypassed checks.
