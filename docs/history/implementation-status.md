# Implementation status

Use this inventory to distinguish implemented contracts from planned work. Start
with the [README capability table](../../README.md#capabilities) for a feature, then
read its domain guide for exact bounds and target support. This page also retains
historical verification notes; those describe the named build and fixture.

| Need | Read |
| --- | --- |
| Current limits and unsupported behavior | [Current boundaries](#current-boundaries) and the feature's guide |
| Where to implement or test a change | [Code map](code-map.md#where-to-make-a-change) |
| Agent commands and recovery | [Quickstart](../guides/agent-quickstart.md) |
| Recorded checks and their scope | [Verification](#verification), linked acceptance records and [performance evidence](performance.md) |
| Unfinished product work | [Remaining roadmap](#remaining-roadmap) |

## Recent integration and design status

[Focused UI/input, tween and audio plugins](../architecture/feature-bundles.md) select those domains without the
full feature bundle. They reuse registration and runtime code; their independent
catalogs and save identities remain explicit. This is runtime composition, not
compile-time dependency pruning or new device support.
`PropertyTargetsPlugin` exposes the shared typed adapters independently;
`TweenPlugin` adds interpolation without sequence playback or skeletal animation.
`AudioPlugin` adds source transport, cue mixing and music without the full bundle;
asset/device and optional dimensional physics requirements remain explicit.

The November 1 navigation additions provide [reserved passages](../reference/navigation-passages.md),
[ordinary-route bindings](../reference/navigation-route-passages.md) and
[lifetime-safe entity targets](../reference/navigation-targets.md). Their guides describe the
opt-in plugins, walking/topology limits and recorded native/Wasm CPU checks.
They do not expand device support or certify complete-game performance.

As of October 29, 2026, these recent additions are implemented:

| Capability | Available contract |
| --- | --- |
| Engine-only scene capture | A guarded scene-only preview produces a browser image with shared player UI and exact native/Wasm snapshot/checkpoint checks, without compiling or exporting. Manifest games retain native-feedback/publication capture routes. [Scope and command](../guides/scene-capture.md), [fresh-agent trial](styling-authoring-trial.md). |
| Standalone playtesting | `engine play` opens a native window on macOS/Windows (`--hot-reload` enables opt-in dev live scene hot-reload with `F6`, atomic candidate admission/rollback, and F3 HUD reload status; rejected with `--target web`, `--coop-join`, and `--offscreen`); `--target web` serves the standalone browser player. Web play defaults to release and can reuse a verified manifest dev build with `--profile dev`. [Launch commands](../../README.md#play-without-the-editor), [desktop hot-reload](../guides/desktop-exports.md#live-scene-hot-reload-development). |
| Compact scene diff | `engine scene-diff --from A --to B` and MCP `engine_scene_diff` compute deterministic bounded structural diffs (`summary`, `entities_added`, `entities_removed`, `entities_modified` with capped JSON pointer diffs) for token-efficient agent verification. [Agent quickstart](../guides/agent-quickstart.md#choose-the-smallest-useful-check). |
| Deterministic multithreading & perf smoke gate | Unified zero-dependency persistent scoped worker pool in `engine_model::parallel` (re-exported as `engine_core::parallel`, shared across `engine_model`, `engine_core`, `engine_render`, `engine_physics`, `engine_physics2d`, `engine_features`, and `engine_desktop`; isolated `engine_assets::parallel`), with `wasm32` inline fallback, 100% bit-exact sequential parity across live parallel ECS waves (`EngineBuilder::add_parallel_system`, `ReadWorld`, `ParallelCommandBuffer`, `StagePlan::parallel_waves()`), `OnDemandPresentation` dirty-row extraction, sprite interpolation/quads, scene/direct-live validation, 2D/3D batch queries, perception, crowd avoidance, budgeted nav, particles, `SpatialHash2d`, rigs/blends, skinning/morphs/mips, and native UI raster, plus `scripts/check-perf-smoke.py` (`13/13` release budgets + `5/5` invariants). [Multithreading evidence](performance.md#deterministic-multithreading--shared-persistent-worker-pool-2026-12-15). |
| Custom WGSL sprite shaders & stdlib prelude | `engine_assets::material_program` injects an 11-function loop-free WGSL stdlib prelude (`stdlib.wgsl`: hash, value noise, 4-octave FBM, circle/box SDF, HSV/RGB, Fresnel, remap, cosine palette, Bayer4 dither) across `Surface`, `Post`, and new 2D `ProgramDomain::Sprite` (`sprite_effect`) programs, validated via `naga` + WebGL2 GLSL ES 300 portability and cached in `engine_render`'s SHA-256 keyed bounded LRU `SpritePipelines` cache (`32` cap). |
| Native desktop audio DSP parity | `engine_desktop::native_audio` supports deterministic zero-alloc stereo Freeverb/Schroeder software reverb (`reverb.rs`, 8 comb + 4 allpass/ch, RT60, pre-delay, 6-wall `AudioRoomFrame` early reflections) and smooth 4-point cubic Hermite independent playback speed/pitch resampling (`0.25..=4.0`) across clip and stream voices on desktop (`mobile = false`); imported impulse-response files remain rejected. |
| Fast-action UDP transport, RFC 6455 WebSocket `ENGF` v1, unified `NetTransport` & deterministic rollback | `engine_runtime::network::channel` provides the unconditional native + `wasm32` `NetTransport` trait (`TransportKind::{Tcp, Udp, Memory, BrowserFramed}`, `NetPacket`, `MemoryNetTransport`), `engine_runtime::network::ws` provides a pure-`std::net` RFC 6455 WebSocket `ENGF` v1 server (`WsNetworkServer`, `kiln network-serve --ws-bind <IP:PORT>`) matched byte-for-byte by `engine_web/src/net_bridge.rs` (`WasmFramedChannel`) and `web/network-host.js` (`createFramedSocketBridge`), `engine_runtime::network::udp` provides zero-dep MTU-safe (`<= 1200B`) binary `UdpNetworkHost`, `UdpNetworkClient`, and NAT-friendly `UdpRoomRelay`, and `engine_runtime::network::rollback::RollbackSession` provides a native+`wasm32` `1..=30` tick checkpoint ring buffer with bit-exact resimulation. [Multiplayer](../architecture/multiplayer.md). |
| Deterministic scripting VM (v1–v11) & live Studio editor | Opt-in `ScriptPlugin` / `ScriptTypesPlugin` (`engine.script@1` `ScriptComponent`, `engine.script_state@1` `ScriptState`) runs a zero-dependency, fuel-bounded (`64..=16_384`), flat-scope zero-alloc (`EvalScratch`) & O(1) AST-cached scripting VM with `libm` bit-exact native/`wasm32` math, easing, damping, geometry/hit-test (`angle_diff`, `point_in_rect`, `point_in_circle`, `circles_overlap`, `aabb_overlap_2d`, `closest_point_on_segment_2d`), SplitMix64 RNG, world/hierarchy/component/label/spatial/facing/input/audio builtins, persistent checkpointed `entity_vars`, `F6` hot-reload, and fast dry-run checking via `kiln script-check [--all-scenes]`, MCP `engine_script_check`, and `POST /api/script-check`; Browser Studio (`web/script-panel.js`) adds presets, snippets, live `Server VM` / `Local Quick-Check` diagnostics, one-click **Check All Scenes**, VM v2–v11 cheatsheet, and guarded commits. [Scripting & rules](../reference/scripting.md). |
| 3D sky dome/clouds/stars, 2-cascade CSM, PBR clearcoat/sheen/rim, procedural LUTs & Studio FX Inspector | `engine.render_pipeline@1` adds opt-in backwards-compatible `environment.sky` (procedural 3D sky dome, HDR sun disc, Mie solar halo, 3-octave FBM clouds, cloud-occluded procedural starfield synced with `ibl_specular`), `environment.shadow.{cascades, cascade_split, cascade_blend, pcf_radius}` (2-cascade CSM + 3D box blend + 10% border fade + 9-tap soft PCF), `environment.fog` (`height_falloff`, `base_height`, `sun_scatter`, `start_distance`), `environment.ibl_specular`, `post.ssao`, `post.tone_mapping` (`aces`/`agx`/`reinhard`/`none`), `post.lut_preset` (zero-asset cached 16³ procedural LUTs: `cinematic_warm`, `cool_noir`, `vibrant_arcade`, `golden_hour`, `crisp_daylight`), `post.{sharpen, dither, bloom.knee}`, and PBR `clearcoat`/`sheen`/`rim` on `engine.material@1` (WebGPU + WebGL2 portable); Browser Studio (`web/effects-panel.js`) exposes Post-FX, LUT presets, Sky Dome presets (`Starlit Night`) & cloud/star/fog-start sliders, and `examples/sky-citadel/` provides a complete playable 3D vertical slice (WASD/Arrow Sky Runner, 3 clearcoat crystal spires, patrolling sentinel hazard, HUD, checkpoint parity). [Renderer capabilities](../architecture/render-capabilities.md). |
| Zero-compile agent CLI loop, genre templates, Studio Health/Auto-Fix popover & engineering constitution | Instant zero-compile CLI/MCP/HTTP tools (`kiln context`, `health` 5-pillar gate, `validate-scenes`, `scene-tree`, `budget`, `asset-audit`, `find`, `schema`, `doctor --perf-only`, `perf-fix` / `POST /api/perf-fix`) measured by `scripts/check-agent-ergonomics.py` (35.3 KiB `sky-citadel`, 33.6 KiB `neon-swarm` full 8-command loop; integrated into `scripts/check-perf-smoke.py --check-agent-ergonomics`), genre starter templates (`kiln new --template game|3d-action|2d-horde|2d-tactics` passing all 5 `kiln health` pillars), Kiln Studio's Perf/Health/Auto-Fix/Scene-Tree/Budget/Asset-Audit popover (`web/perf-audit-ui.js`), Steamworks shipping helpers (`SteamAppManifest`, `write_steam_appid_file`, `kiln verify-package --require-steam`), and workspace engineering invariants in [CONSTITUTION.md](../../CONSTITUTION.md). [Agent quickstart](../guides/agent-quickstart.md), [Steamworks](../guides/steamworks.md). |
| Lean Wasm feature gates & package verification | Optional `physics3d` / `physics2d` (`engine.toml [build]`) and default-on Cargo feature gates (`compressed-audio`, `shader-compiler`, `gltf-3d`, `text-shaping`) power `scripts/build-web.sh --2d` (`-29.5%` raw) and `--2d-webgpu` (`-37.0%` raw `.wasm`); web exports record `manifest.size_summary`, and `engine verify-package` (`engine_cli::verify_package::{web,desktop,android}`) checks web (`--target web` Wasm `\0asm` magic, manifest SHA-256, ship hygiene & `size_summary`), desktop/Steam, Linux, and Android packages. [Wasm size evidence](performance.md#wave-10-deep-2d-wasm-feature-gates-compressed-audio-shader-compiler-gltf-3d-text-shaping-2026-12-15). |
| Large numbers | Opt-in `engine_core::numeric::BigNum`, `EngineBuilder::enable_big_numbers()`, canonical saves, UI formatting tokens, numeric scenario assertions and discovery. [Numeric bounds](../reference/big-numbers.md). |
| Interactive collection rows | Up to three per-row buttons, presentation-only live updates, current-tick activation events, lifetime/source guards, mouse/touch/keyboard input and save restoration. [Collection API](../reference/ui-collections.md#collection-buttons-and-live-prices). |

Approved designs remain distinct from executable APIs:

| Design | Implementation boundary |
| --- | --- |
| [Platform services](../architecture/platform-services.md) | The shared host driver, mock provider, and [Steamworks desktop adapter boundary](../guides/steamworks.md) (`engine_platform_host::steam`: `SteamBackend`, `SteamPlatformProvider`, `SteamCloudBridge`, `SteamAppConfig`, `SteamAppManifest`, `write_steam_appid_file`, `validate_steam_appid`, `SteamworksRuntimePlan`, `MockSteamBackend`, plus `kiln verify-package --require-steam` / `--steam-appid`, zero proprietary SDK deps) are implemented. Web ship exports support first-party consent and analytics. Proprietary native vendor SDK wrappers (e.g., `steamworks-rs`, StoreKit, Play Billing) remain game-owned or planned. |
| [Platform agent surface](../architecture/platform-services.md#agent-discovery) | `engine platform` (also MCP `engine_platform`, `POST /api/platform`) implements all seven actions over the selected application's `engine.platform@1` channel and manifest: `catalog`, `schema`, `inspect`, `validate_event`, `bindings_template`, `journal` and `simulate`. Read-only; `simulate` runs `DeviceLife` in memory. An application without `engine_platform` is `platform_unregistered`; the bundled registry is never read. Discovery lists `host_channel` and `extension` kinds. Proven by `crates/engine_cli/tests/platform_cli.rs`; HK-24a reads the game's bindings through it. |
| [Mobile embedding hosts](../architecture/mobile-hosts.md) | The C ABI header, compatibility checks and MobileCore exist: `native/mobile/{core,ffi,lifecycle}.rs` implement the exported `engine_host_*` functions, the lifecycle state machine and the H1-H17 frame stages, with stub modules for the later packages. Device loss is recovered (three per 60 s, the fourth is a saved `device_lost` fault), an OBSCURED detach keeps a headless device (raw surfaces still drop it), `memory_warning` and `audio` act on the caches and the stream, and without `EH_FLAG_DEV_DIAGNOSTICS` no report or input trace is kept. The winit and UIScene-seed hosts are thin adapters over it, and `scripts/check-mobile-embed.py` drives it on macOS (not mobile-host evidence). A slot that fails to restore enters RECOVERY with the disk untouched, F4 `START_NEW` moves the slot records to `saves/backup-N/` (newest 3 kept) and runs fresh, and the slots are written every 10 s of ACTIVE time (BETA-E2, MH-07). MH-07 adds the rest of the Android restore matrix (exact, progress, previous, foreign, fresh), `EXPORT_SAVES`, the save jobs with `SAVE_IN_FLIGHT` and `wake`, the EI-438 commit barrier and the Kotlin recovery screen with backup rules. The Swift shell's recovery screen, platform services and frame pacing remain planned. Use the existing [Android](../guides/mobile-exports.md) and [iOS](../guides/ios-exports.md) export contracts. MH-09a1 adds a no-module platform host to MobileCore: it delivers the session, the clock, lifecycle and resumed facts and keeps `saves/platform.journal`. MobileCore writes `saves/platform.journal` in the same poll or frame that journaled a grant (B5, MH-07b). MobileCore routes the platform driver's port messages to the shell's modules through `service_request` and `engine_host_service_event` (B1–B10, MH-09a); the bindings come from `player/platform.json`. On Android, MH-09b's `core.router` module supplies the outbound router (R5) and the shell's `RouterQueue` (`engine-services`) carries the inbound half: send order, `EH_BUSY` retried after a poll, one poll after each delivered batch; `lab.echo` answers every request for the emulator round trip; the Swift router stays with the iOS chain. Every mobile fault (panic, `runtime_error`, `device_lost`, `restore_failed`) writes `<data_dir>/crash/last-fault.json` (`engine.last-fault@1`) through a panic hook in `native/mobile/crash.rs` (REL-9a); the crash module that reports it is REL-9b. |
| [Pixel presentation](../architecture/pixel-presentation.md) | Explicit instance sets, analytic bursts, bounded material toon ramps (with GLB part rows, row-index textures, glint and band dither) and silhouettes are implemented; integer pixel fitting, overscanned targets, pixel views, tone bypass and LUT grading are implemented. Pixel-mode camera snapping/picking, the outline strength multiplier, crease outlines and the `pixel.outlines` parameters are implemented. Entity and group pixel snap (`engine.pixel_snap@1`), the dither fade (`engine.dither_fade@1`) and authored texel-snapped shadows (`render_pipeline.environment.shadow`) with lazily allocated shadow maps are implemented. Pixel sprites in 3D (`engine.sprite@1` `orientation`, `pixel_scale`, `depth`, `alpha`, `outline_ids`; `engine sprites prepare` `pixel_scale`) are implemented for the primary view (the corner snap in orthographic pixel mode). Existing sprites, particles and rendering features retain their own contracts. |
| [Stylized UI](../reference/ui-stylized.md) | Collection interaction, face states, bitmap fonts, text effects, UI pixel grids, presentation motion and overshoot are implemented. The desktop window and browser player pass the renderer's pixel receipt (`k`, `origin`) to the grid, and a desktop surface above the 4096 px / 8 Mi pixel expansion budget degrades to the unexpanded raster; mobile hosts are pending. Target-specific checks and remaining bounds are in the guide. |
| [Release validation policy](../architecture/validation-policy.md) | Implemented (PX-18b): `ValidationPolicy`, forced Full points, component-local checks over the `tick_dirty` set, the `engine.platform@1` watermark, `Engine::validate_full`, MobileCore's `for_build()` with the development override and receipt, and the `engine profile` `validation` field. Lab-request and device tooling and the shadow script are PX-18c's; dirty-row presentation is CONT-5's. |
| [Dirty-row presentation](../architecture/device-lab.md#decision-rules) | Implemented (CONT-5): `engine_core` recomputes only dirty presentation rows at each step from cached base rows, with `PresentationModifierScope` on modifier registration (sprite and tile animation `RowLocal`, chunked animation `Rows`, collider shadows `World` gated on a collider occluder), `Engine::set_presentation_mode` (`DirtyRows` default, `PerTick`), `Engine::presentation_receipt`, a debug full-build comparison on every step and the `engine profile` `presentation` field. Hosts are unchanged. |
| [Frame pacer](../architecture/mobile-hosts.md#frame-pacer) | Core implemented (PX-16): `engine_runtime::frame_pacer::FramePacer` (states, rates, the phase-locked vsync rule, the tick cap, `report()`) with its Android and iOS host-hook map, and the opt-in resource `engine.presentation_activity@1` (`engine_features::presentation_activity::register`; `FeaturesPlugin` does not register it). MobileCore (`native/mobile/pacing.rs`) and the Android shell are wired (MH-08): each Choreographer callback admits its own time, Skip frames run every stage but H8-H14, and C4 carries the pacer's one rate. The winit dev route has no Choreographer, so it asks for the next callback at once after a presented frame or a resource readiness wait, and about 1/60 s after any other. The pacer is Active until the first frame after launch or resume (EN-35). The browser ship shell (`crates/engine_web/src/frame_pacer.rs`, `web/player.js`, `web/game-host-ui.js`) wires `WasmFramePacer` in the rendered-only `requestAnimationFrame` model (skipping vsyncs while preserving 60 Hz simulation parity, `tick_cap` overload accounting, activity/battery/visibility hooks, EN-35 first-draw hold, and `progress().pacer`/`profile().pacer` telemetry; dev shell and `?measure=1` unchanged; verified via Rust unit tests, wasm32 clippy, and Node host checks, not real-browser Playwright power/frame-rate capture). iOS remains parked with the iOS chain. |
| [Release pipeline](../architecture/release-pipeline.md) and [device lab](../architecture/device-lab.md) | Store signing/upload automation and the proposed device-lab system remain planned; existing package/check scripts have narrower documented scope. |

Exact saves require a compatible simulation/catalog and initial content. The
collection structural-hash change does not migrate older exact saves. Use the
separate [durable progress](../architecture/progress-saves.md) contract for game-owned migrations.

## Runtime primitives

[Entity pools](../architecture/entity-pools.md) provide scene-local bounded spawn slots, predecoded
reset fragments, deterministic lowest-slot acquisition, fresh incarnations and
checked returns with explicit reference repairs. Idle slots are absent from the
live world; complete saves preserve occupied and expired leases. Prewarming does
not retain solver/GPU allocations or make spawning allocation-free. Native/Wasm
physics/save coverage and a separate allocation comparison use the lifecycle prefab.

[Ownership-scoped reservations](../architecture/reservations.md) add fixed-capacity pools, strict
FIFO all-or-nothing grants, immediate release/cancellation and next-boundary
promotion. Pool and claimant incarnations remain distinct; live checks reject
stale owners before cleanup. Paused boundaries settle requests, while restore
preserves historical state without grants. Bounded terminal receipts require
acknowledgement. This is logical coordination, not automatic navigation or
multi-resource deadlock prevention.
Opt-in [atomic reservation guards](../architecture/atomic-commands.md#live-reservation-preconditions)
recheck exact live grants before mixed batch effects. Saves retain stale handles
without renewing them; successful guards do not consume grants.

[Material outlines](../reference/material-outlines.md) add opt-in, depth-aware outer silhouettes
for opaque and cutout 3D objects, with linear RGB and 1..4 internal-pixel widths.
Each object has an exact derived identity; instance tables retain their explicit
identity policy. Transparency draws afterward, and picking stays geometric.
Optional `strength` (a `DstColor x strength` silhouette) and `crease` (additive interior edges, with
`render_pipeline.pixel.outlines`) fold the frozen pixel outline design into the same object.

[Toon materials](../reference/toon-materials.md) add 2..8 lighting bands, inline linear colors
or immutable sRGB palette atlases, and per-instance/burst row selection. Shared
alpha, emission, fog and post-processing remain explicit. GLB material-name part rows,
the `row_index` base-texture mode, a Blinn glint and Bayer band dither are optional
fields of the same `toon` object (the frozen `engine.toon_shading@1` folded in); its
outline fields are on `engine.material@1.outline`.

[Unlit 3D materials and selectable tone mapping](../reference/unlit-materials.md) provide
independent `shading: "unlit"` and `post.tone_mapping: "none"` options, preserving
PBR/ACES defaults, alpha/depth/picking and explicit fog/post effects. LDR target
quantization remains; this does not implement palette-exact pixel/toon rendering.

[Independent world resolution](../reference/render-resolution.md) supports a proportional or
fixed primary target, nearest/linear composition and centered contain/integer
fit, with opt-in primary orthographic camera snapping and residual compensation
through 1–4 texels of bounded overscan. Visible dimensions and padded target
budgets remain distinct; camera movement does not allocate targets. The composed camera
is shared by drawing and pointer mapping; physics and authored transforms stay
unchanged. Perspective and secondary cameras are not snapped. UI remains full-surface; pointer queries reject letterbox regions. Existing
GPU admission, resize and browser/native recovery retain the policy. The broader
complete world pixel design remains separate.

Four opt-in [data primitives](../architecture/core-primitives.md#data-sharing-primitives) add
bounded incremental mutation journals with independent saved cursors,
registered typed entity relationships with deletion policies, collider-free
XY/XYZ point indexes, and checked serial system callbacks with restricted typed
access. Spatial observations can use a retained journal-driven cache with sparse
BVH refits; checked callbacks do not imply parallel execution or a Rust sandbox. See their linked
contracts for installation, limits and verification.

[Typed component queries](../architecture/typed-queries.md) select required, optional and excluded
components through cached archetypes, borrow rows in stable UUID order and track
mutable access through the existing journal and hierarchy invalidation. Explicit
saved cursors support independent changed-only consumers; removed/nonmatching rows
remain journal events rather than borrowed query results. Checked systems can
queue structural edits through the broad `$commands` capability, retaining the
existing next-unpaused-boundary, incarnation and checkpoint contracts. This adds
neither parallel scheduling nor immediate structural mutation while iterating.

[Ownership scopes](../architecture/ownership-scopes.md) add opt-in nested action lifetimes attached
to one entity incarnation. Cancellation closes scoped timers, subscriptions,
runtime jobs and queued commands while preserving unrelated work and prior
receipts. Graph and adapter bindings survive saves; expired owners settle at the
next accepted boundary, including paused calls. Explicit release waits for
retained timer/job observations. This does not add game action policy or undo
already applied effects.

[Scoped scalar value modifiers](../architecture/value-modifiers.md) keep typed bases separate from
bounded additive, multiplicative and priority-override contributions. Explicit
scope cancellation removes contributions without restoring stale base values;
both source and target incarnations survive saves. Registered bounds and stable
ordering define finite resolution. Games consume resolved values through their
existing subsystem adapters; this does not introduce automatic component writes
or a game-specific stat/effect framework.

[Atomic runtime batches](../architecture/atomic-commands.md) combine deferred entity edits,
opt-in typed resource compare/exchange, typed component insert/replace/remove and
message publication. Component observations pin presence/value and incarnation;
unrelated movement or presentation-component edits survive queued mutations.
Read-only typed preconditions retain dependent component presence/value or resource
values without writing them; admission and execution recheck the original inputs,
and checked submission requires their read permissions. Complete entity candidate
validation remains the staging path. [Staging measurements](atomic-staging-performance.md)
cover small batches through 4,096 entities and reduced validation allocations. Detached
preparation precedes all domain writes; stale observations, capacity failures and
expired owners produce durable rejected/cancelled receipts. The existing queue
orders batches and preserves them through pause and saves. This is bounded staged
publication, with no rollback of arbitrary callbacks or later systems.

[Budgeted runtime jobs](../architecture/runtime-jobs.md) add typed captured computations, serial
by default with opt-in bounded native parallel steps and serial Wasm fallback.
They preserve deterministic per-tick work quotas, a saved fair
cursor, incarnation cancellation and next-boundary completion receipts. Producers
explicitly replace stale input revisions; the engine does not infer dependencies.
Callbacks remain trusted and cannot be preempted by a wall-time deadline.
[Spatial volumes](../reference/spatial-volumes.md) add collider-free XY/XYZ sphere and affine-box
overlap observations, with bounded queries and retained journal-driven BVH refits.
Ill-conditioned composed boxes reject explicitly; raw volume queries provide
no physical contacts. Tracked enter/exit delivery is a separate opt-in plugin. A shared graph-search fixture
verifies their composition and exact native/Wasm saved continuation.

[Budgeted 2D navigation](../reference/navigation2d-budgeted.md) applies those jobs to physical
circle followers through an explicit plugin. Searches capture the prepared graph,
retain their frontier in saves, wait stationary under queue pressure and cancel
when their source, request or incarnation changes. Existing synchronous routing
remains the default. Shared quotas bound declared graph operations, not complete
frame time; preparation, physics and serialization still have costs.
[Budgeted 3D navigation](../reference/navigation-budgeted.md) adds opt-in captured portal/link
searches with saved partial edge expansion, shared runtime-job quotas, two capture
attempts and one canonical completion check per follow tick. Independent saved
cursors rotate admission and completion. Pending followers emit zero intent;
cancellation and restore preserve lifetime, request and geometry provenance.
Canonical completion checks remain outside the search quota.
[Shared destination fields](../reference/navigation2d-shared.md) optionally reuse one reverse
search across compatible followers, with bounded extraction and an eight-field
cache. Unserved searches survive saves exactly; served routes retain explicit
provenance. The shared planner declares its own optimal-path tie rule and remains
opt-in, especially for unrelated goals that cannot benefit from shared work.

[Budgeted perception](../reference/perception-budgeted.md) optionally rotates complete sensor
sight samples through a saved fair cursor. A quota bounds target tests and hence
rays; hearing delivery and memory decay still run on every perception boundary.
Dated sight observations expose explicit freshness without reporting skipped
samples as new sightings. Owners, cursor and retained observations survive saves;
paused gameplay freezes their age. Boolean 2D/3D ray queries stop at the first
occluder, while default perception retains its complete observation contract.

[Tracked spatial overlaps](../reference/spatial-overlaps.md) build on volume queries with
explicit incarnation-owned watches and sampled membership. A game-ordered serial
system publishes typed next-boundary enter/exit messages; cancelled or expired
sources emit final exits before removal. Global pause freezes sampling, while
already pending messages follow the existing delivery-boundary contract. Saves
retain membership and pending delivery without resampling on load. Bounds reject
excess membership or event backlog rather than dropping transitions.

[Swept triggers](../reference/swept-triggers.md) detect relative translation crossings of sphere
or upright capsule sources against moving sphere/affine-box volumes in XY/XYZ.
Typed next-boundary interval observations, explicit teleport resets and saved
sampled histories preserve continuation. Work/event overflow rejects atomically;
rotation or shape changes use endpoint observations rather than rotational sweeps.

[Camera composition](../reference/camera-composition.md) adds incarnation-owned overrides,
live disabled follow-camera providers, interruptible blends and deterministic
additive shake/recoil. Saved samples and progress preserve pause/load continuation;
projection changes and explicit cuts reset presentation interpolation. This covers
perspective/orthographic follow views, not camera2d framing. The optional
[final physics bridge](../reference/camera-obstruction.md) samples the completed blend and
impulses, retains requested/resolved views and obstruction diagnostics, and saves
recovery history. Protected camera presentation uses completed samples without
unsafe interpolation; unresolved overlap or placement conflicts stay explicit.

[Runtime tweens](../reference/runtime-tweens.md) interpolate registered typed properties toward runtime-selected endpoints. Tickets own targets, release on completion/cancellation, pin incarnations, support gameplay or explicit domain clocks and preserve captured endpoints/progress in saves. Existing sequence/subsystem ownership remains enforced.

[Procedural geometry](../reference/procedural-geometry.md) supplies bounded component-owned indexed triangle meshes, atomic replacement, source-hashed transient GPU caches and shared material/shadow/picking paths. [Vertex programs](../reference/vertex-programs.md) add bounded presentation deformation; [render textures](../reference/render-textures.md) expose secondary camera outputs as material base color through a one-way graph.

[GPU particles](../reference/gpu-particles.md) are an explicit compute-only visual path, separate from authoritative CPU particles: saved source pins, seeds and fixed-tick phases reconstruct looping local-space ballistic billboards or finite local/world-space batches with queued bursts, integer rates, drain/stop/restart and saved birth transforms. Both modes support [aspect ratio, velocity alignment and capped stretch](../reference/particle-billboards.md), shared with CPU quads, plus disk/ring and sphere/shell birth positions, independent cone velocity, optional PNG/JPEG atlas flipbooks and bounded size/color/rotation lifetime curves. Shape validation is shared with CPU emitters; default boxes preserve original source pins and sampling. Textures use declared asset ownership; style/phase changes reuse particle buffers. Optional soft intersections share opaque-depth reconstruction with CPU billboards; nonadditive compute particles join weighted transparency with the shared triangle cap. Native/WebGPU support is capability-gated; WebGL2 rejects it. Conservative per-view bounds skip offscreen uploads/compute/draws while retaining saved clocks, birth frames and buffer ownership; secondary views decide independently. This is not arbitrary compute scheduling or collision-driven gameplay. See [verification procedure and limits](runtime-rendering-verification.md).

[Damped motion](../reference/damping.md) supplies bounded serializable scalar/vector critically
damped state with response time and magnitude speed limits. Wrapped angles and
shortest quaternion error damping add world angular velocity with explicit
180-degree/sign conventions. Optional position and aim/copy rotation constraints
retain both velocities through pause and exact saves; explicit reset clears them.
Quaternion damping uses a per-sample tangent approximation, not exact changing-axis
finite-time integration. No automatic teleport detection or force physics.

[Transform constraints](../reference/transform-constraints.md) provide ordinary-entity aim and
weighted world-space position/rotation copying with explicit offsets and axes.
A bounded dependency graph includes hierarchy influence; complete outputs stage
before publication. Constraints reject competing transform writers and physical
descendants. Target incarnation expiry and source edits require explicit reset;
saved captured samples validate without resampling live targets. Scale remains
unowned. This is fixed-tick transform control, not a physical joint or general
expression graph.

[Spatial paths](../reference/spatial-paths.md) add bounded world-space XY/XYZ cubic curves,
reusable distance samplers and checkpointed follower intent. Loop/clamp, signed
speed, pause, explicit seek/reset and source-incarnation expiry preserve sampled
history through saves. The opt-in root nonphysical translation adapter rejects
competing transform authority and leaves rotation/scale unchanged. Tables are
transient; source changes stop followers until explicit reset. This is sampled
polyline geometry, not automatic orientation, obstacle navigation or a physical
path follower.

[Live visual tuning](../guides/visual-preview.md) adds bounded Studio UI/material overlays,
with shared Rust layout/projection, target incarnation pins, atomic validation,
guarded replacement/revert and device submission rollback. Overlays never enter
gameplay state or saves; restore clears them. This is scalar visual tuning, not
asset reload, arbitrary scene mutation or a native desktop tuning interface.

Target-aware `engine verify` now supports web and native macOS, sharing development
tests/UI/native-Wasm parity and doctor diagnostics. Native full verification reuses
package integrity and actual GPU/save/relaunch/resume checks; unavailable devices
fail rather than being counted as verified. Mobile and Windows coordinator routes,
physical input and audible-output claims remain outside this slice. See
[verification scope](../guides/game-verification.md#target-selection).

[Target-aware project doctor](../guides/project-doctor.md) aggregates existing static scene,
asset and native capability validators with local prerequisite presence checks.
It exposes bounded structured diagnostics through CLI/MCP/HTTP, refuses stale
application fallback and never builds or runs startup. It is not runtime, composed
world, device or export acceptance; reports enumerate unchecked scope.

[iOS native export](../guides/ios-exports.md) adds arm64 Simulator and unsigned device apps using the shared mobile runtime loop and wgpu Metal renderer. Touch uses UIKit safe areas; resign-active saves and releases devices, and become-active recreates them around the retained window. Single-scene/development bounds apply; device signing, store distribution and physical-phone acceptance remain separate. See [iOS evidence](../evidence/ios-acceptance.json).

[Android development export](../guides/mobile-exports.md) adds an arm64 native APK, shared Rust runtime/wgpu rendering, captured touch controls, background suspension and app-private save restoration. The initial host supports single scenes and development signing; world/page streaming, production store packaging, physical-device performance remain outside this Android slice. Consult the [mobile acceptance record](../evidence/mobile-acceptance.json) for actual device evidence.

The [Android Gradle route](../guides/mobile-exports.md#gradle-route-aab) (`--package aab --channel lab|internal`, `engine verify-package`) renders the pinned `hosts/native-android` template into a signed bundle and a lab universal APK with 16 KB-aligned native libraries, target API 36 and a Java inset bridge. It needs the Gradle wrapper and AGP cache (I-7); the lab overlay proxy, host modules and the Kotlin `EngineActivity` are not part of this v0, and no Play upload has been run.

November 9, 2026 (REL-1b): the Gradle 8.13 wrapper (`gradlew`, jar, properties with the published `distributionSha256Sum`) is committed and `android.builder.sdkDownload=false` is set; the lab AAB and universal APK, and the internal AAB, are built offline and proven on the API 36 AVD (hk_pixel8).

[Runtime entity lifecycle](../architecture/entity-lifecycle.md) supports atomic structural batches with explicit reference repair, wildcard prefab reference remapping, and checkpointed entity generations that distinguish same-UUID physics body/joint respawns. The engine-only native/Wasm fixture covers spawn, recycle, rejected removal, repaired subtree destruction and exact save continuation. Low-level destruction remains available. Opt-in deferred structural commands run before systems at the next unpaused tick, pin owners and endpoints to entity generations, and retain bounded pending work and unacknowledged completion receipts through checkpoints. Subsystem-specific queued work and resource cleanup remain explicit plugin policy. See the [deferred boundary contract](../architecture/entity-lifecycle.md#deferred-commands-and-lifetime-ownership).

[Time domains and reusable timers](../architecture/time-domains.md) are opt-in kernel primitives: up to 16 independently scaled/paused local clocks and 256 one-shot/repeating timer records with lifetime ownership, durable firing counts and exact checkpoint continuation. Independent domains advance on paused step calls, including neutral samples requested by visible browser playback. Opted-in systems use a domain and processing mode; ordinary gameplay stays frozen. This is not wall-clock scheduling or automatic subsystem time scaling.

[Core primitives](../architecture/core-primitives.md) provide bounded typed next-boundary message channels with independent retained subscriber cursors and incarnation cleanup; inherited activation with explicit system/query gates and physics/playback adapters; atomic world-preserving TRS reparenting; and composed runtime queries with serialized change baselines. Complete native/Wasm continuation and a real-browser paused save/load fixture cover their composition. Custom plugins must adopt activation; query observations are explicit full-entity comparisons, not incremental dirty indexes.

[Shared hierarchy propagation](../architecture/core-primitives.md#shared-hierarchy-propagation)
maintains immediate child edges and lazily caches composed matrices and inherited
activation. Typed writes and committed structural edits invalidate affected
subtrees independently of the change journal. Transform and activation dirty lanes
remain separate; matrices preserve the original root-to-leaf arithmetic, including
transformless nodes. Derived caches and work counters are private to each live
world and rebuilt for restore; authoritative checkpoints retain their existing
format. This does not add parallel scheduling.

[Device scenario tapes](../guides/scenario-inputs.md) exercise live InputMap bindings through
scenarios, profiles, change workers and exact native/Wasm save continuation. Holds
repeat state but consume motion/wheel impulses once; real OS input needs host checks.

[Pointer input](../reference/pointer-input.md) provides recorded camera rays and explicit
world-plane action bindings on browser and native desktop. Legacy XY pointer
bindings remain 2D-only. Optional authored `pointer_lock` capture is implemented
on browser and native desktop, with acquisition/lifecycle checks on both browser
backends and actual macOS OS grabs. Mobile hosts feed an unconsumed touch to the pointer
(button 0, world point and ray); mobile pointer capture is
unsupported; embedded WebViews may lack or refuse the API. Relative mouse travel
and physical hardware sensitivity are not cross-device equivalence claims.

[Input contexts](../reference/input-contexts.md) add opt-in scene-local stack routing, modal/selective consumption, shared held/pressed/released observations and bounded expiring press queues. Context owners use incarnation tokens; saves retain raw/routed history and buffers. Browser capture resets enter the deterministic input tape and require held controls to release. Contexts do not unpause simulation or route DOM widget edits; gamepad browser evidence uses controlled samples rather than physical hardware.

[Controller input](../reference/controller-input.md) adds native desktop device sampling,
explicit connection-generation/player claims, guarded host preference overrides,
controller UI navigation and bounded incarnation-owned feedback intent. Browser
and native adapters share Rust routing. Disconnects drop claims; saves do not
restore physical connections or replay old rumble. Mobile controller input remains
unsupported, and the native macOS backend has no rumble output.

The opt-in [controllable character recipe](../guides/controllable-character.md) composes a
local 2D motor, sprite, camera, respawn HUD and existing pause controls. Focused
discovery reports installation status; guarded preparation and scene admission
share wiring validation. A small native/Wasm fixture checks exact saved continuation.
The [interaction recipe](../guides/interaction-recipe.md) adds explicit target selection,
typed eligibility/completion calls and prompt/progress UI. Its extended fixture
checks real browser input and exact native replay of captured samples.
The [objective/game-flow recipe](../guides/objective-game-flow.md) adds bounded explicit
interaction-source counters, acyclic prerequisites, won/failed state, a dedicated
HUD and in-place restart through a typed game reset callback. Game effects remain
plugin-owned; restart preserves the simulation clock and unrelated solver/world
state. The focused fixture includes real browser save/load across page reloads.

Date: October 18, 2026. Stage: guarded multi-scene authoring, isolated campaign debugging, three independent games, reusable 2D/3D gameplay systems, incremental development builds, standalone player packaging, a shared skinned-character pipeline, and multi-scene campaign sessions. Imported-character game integration and standalone save/reload pass on both desktop GPU backends. Twelve earlier fresh-agent submissions passed independent simulation checks and 47/48 browser runs; conflicting fixture instructions invalidate that cohort's strict clean admission. Twenty complete edit-to-play samples measured 7.87s median and 10.14s p95, narrowly missing the 10s target. The full public-preview design gates remain open.

The [engine capability expansion](../evidence/engine-capabilities-acceptance.json) adds bounded
3D hulls/compounds and queries, triangle-derived navigation and traversal, local
shadows/material detail, animation modifiers and morphs, additive world composition,
and measured rich text/grid layout. Its 990 passing workspace tests, exact
native/Wasm comparisons and 33 real-browser fixture cases are recorded separately
from earlier game acceptance and agent trials. Four existing opt-in tests remain
ignored. The contracts and limits below describe the implemented scope.

The profiling/interpolation milestone is verified: eight 120-active-second Signal
Run trials passed the declared local desktop campaign gates on WebGPU and WebGL2,
including zero discarded simulation time and observed memory bounds. Native median
tick time fell from 7.65 to 4.60 ms in the recorded sequential comparison, while
full replay, validation and save contracts stayed exact. See [performance evidence
and limits](performance.md); these measurements do not establish mobile or cold
network startup readiness.

3D navigation provides generated planar and triangle-derived walkable surfaces,
explicit clearance/slope profiles, deterministic portal/link queries, physical jump/drop
traversal, sampled dynamic obstacle closures and bounded local crowd avoidance.
Read-only CLI/MCP/HTTP preparation returns the original guards for persistence;
Studio displays routes without changing simulation. Signal Run sentinels patrol,
pursue and return through the same follower, with a separate detour/blocked/island
course. See [navigation contracts](../reference/navigation.md) and [milestone evidence](../evidence/navigation-acceptance.json).

Dedicated [2D navigation](../reference/navigation2d.md) routes through explicit weighted world-XY
grids with conservative radius-plus-skin clearance. Optional physical followers
submit one-tick intent to the swept-circle motor, retain request/route/retry state
and certify arrival from actual completed movement receipts. Behavior commands and
conditions expose movement, cancellation, pending requests and terminal outcomes.
[Agent authoring](../guides/navigation2d-authoring.md) shares guarded inspect/prepare/route
operations across CLI, HTTP and MCP. This scope excludes platformer route planning,
automatic collider baking and runtime observations; [explicit dynamic carving and local crowd steering](../reference/navigation-expansion.md) extend physical followers.

Deterministic pooled 2D/3D particle effects now support bursts, continuous rates,
local/world simulation, isolated seeds, color/size curves and atlas flipbooks.
[Shaped births and timed schedules](../reference/vfx-expansion.md) add uniform disk/sphere
emission, cone velocity and a separate checkpointed emitting clock. Explicit
commands, authored scheduled bursts and continuous rates share bounded capacity
with deterministic admission order.
The renderer combines XY particles with sprite ordering and camera-facing particles
with transparent meshes, using alpha/additive blending and opaque depth. CLI/MCP/HTTP
and Studio share isolated guarded candidate previews. Both games own their event
triggers. [Particle interactions and decals](../reference/effects-expansion.md) add bounded 2D/3D point
collisions, delayed collision/death sub-emitters, static mesh particles, opaque-depth
soft fading and receiver-clipped decals. Exact native/Wasm collision saves and
actual WebGPU/WebGL rendering are verified separately. Remaining limits include
GPU particle trails, general-purpose GPU particle programs, volumetrics and exact per-pixel fragment-list compositing; bounded weighted transparency is available. See the
[particle contracts](../reference/particles.md) and [acceptance evidence](../evidence/particles-acceptance.json).

[CPU particle-attached trails](../reference/particle-trails.md) now share ribbon rendering and the 4,096-point world budget with standalone trails. Birth serials isolate histories, completed motion includes collisions, detached tails drain after death, saturation drops only new trails with saved receipts, and exact saves retain histories.

Separate fixed-tick trails retain bounded local/world point histories, explicit
breaks, width/color curves and whole-image ribbon UVs. Typed behavior controls,
source-bound save validation and guarded CLI/MCP/HTTP preparation/preview share the
same Rust implementation. History samples after animation and physical movement;
rendering receives immutable points and extrudes shared-edge ribbons per camera.
Sharp/short turns narrow the join, and near reversals or camera-parallel segments
split deterministically. These trails are unlit and have no collision, arbitrary
material programs or GPU simulation. Standalone and particle-attached billboards
support [soft intersections](../reference/soft-trails.md) through the existing opaque depth,
including weighted/additive blending and named/padded views. See [trails](../reference/trails.md).

[Browser playtest recording](../guides/playtest-recording.md) connects opt-in Studio/player
input capture to ordinary scenario replay and verification. Bounded recordings
retain original checkpoints, logical inputs/messages, ordered pause controls,
per-boundary hashes and canvas evidence. Explicit assertion-based promotion
supports compatible checkpoint regression or verified fresh-start cases; native/
Wasm save continuation shares these rules. Single scenes only; no raw device
replay, rolling history, automatic intended-behavior inference or visual proof
from state hashes.

Studio's [direct debugger frame handoff](../guides/debugger.md#direct-agent-handoff-to-an-open-studio)
exposes the existing startup-free preview to agents. It returns an exact-state,
canvas-submission and live UI-layout receipt while freezing automatic ticks,
including paused domains. A [fresh-agent trial](../evidence/feedback-loop-acceptance.json)
identified duplicated experiment setup as the missing connection; guarded native
edit/check operations already completed in 0.243 seconds in that local fixture.
This is state-checked local feedback, not verified publication provenance or GPU
completion. Retained-build capture remains the stronger provenance route.

[Headless batch capture](batch-capture.md) restores independent jobs into warm
Wasm/browser workers, advances fixed ticks without real-time pacing and renders
only selected offsets. It verifies a frozen publication once, bounds workers,
ticks and PNG output, supports cancellation, and optionally compares complete
native endpoint snapshots and saves. Jobs without that oracle explicitly report
restore-only verification. This is browser offscreen capture, not native desktop
GPU evidence or a general game-performance guarantee.

[Live scenario UI observations](../guides/scenario-feedback.md#observe-live-ui-at-input-boundaries)
resolve bound text, visibility, geometry and interaction eligibility from the
running world at explicit input boundaries. Shared assertions and complete
post-checkpoint layout comparisons contribute to scenario success. Native feedback
and native/Wasm verification use this same bounded primitive; device rendering
remains separate evidence.

[Compact scenario feedback](../guides/scenario-feedback.md) provides opt-in bounded assertion
and JSON-pointer projections through CLI/MCP/HTTP. Selection follows complete
execution and save-continuation checks; full output remains the default and the
verifier explicitly retains it. [The UI/VFX iteration proof](../evidence/scenario-feedback-acceptance.json)
compares failed-before/passed-after guarded edits and exact browser states on both
rendering backends without creating a game or copying build caches.

## Rendering implementation notes

Renderer [stable draw sorting](sorting-work.md) avoids sorting allocations for
already ordered lists and removes the redundant sprite-only draw sort. Unordered
lists retain adaptive stable sorting; there is no additional retained cache.

Renderer [particle expansion scratch](particle-scratch-work.md) reuses an empty
billboard array across views with scoped borrowed lifetimes, error cleanup and a
2 MiB retention cap, separate from the 6 MiB upload-staging cap.

Renderer [environment diagnostics](diagnostic-work.md) capture owned typed records
and defer JSON objects until a reader asks. Exact report values, per-view reset
and rejection behavior are preserved; empty retained capacity has a 2 MiB bound.

Renderer [draw-list selection](draw-selection-work.md) borrows ordinary entities
and owns only active mesh-LOD replacements. Opt-in fixture attribution records
per-stage allocations; production builds omit the probes. Existing fallback,
fade ordering and save/pixel contracts remain unchanged.

Renderer [CPU upload staging](staging-work.md) reuses bounded mesh, sprite and
particle buffers across views, clears them on success/rejection and caps retained
capacity at 6 MiB per renderer. Native/browser fixtures cover warm work, smaller
scenes and save recovery; allocation reductions do not establish FPS gains.

CPU quad and trail [material effects](../reference/effect-materials.md) now reuse owner surfaces and typed sequence parameters, preserving saved histories and fixed shader time. Fragment-only support includes dormant dependency admission, soft fades, alpha/additive/weighted rendering and native/browser fixtures; mesh/compute particles and vertex hooks remain unsupported.

## Implemented architecture

Multi-scene worlds now use a directed graph on an ordinary authored scene, resolved through shared project operations. A `WorldSession` owns one active engine and one optional prepared candidate. Explicitly session-scoped typed resources transfer before destination startup. Additive layers share one simulation and physics world; bounded region streaming prepares atomic membership changes with hysteresis. Explicit persistent roots and descendants carry live components across travel, and composed worlds preserve a continuous clock. Scene IDs, entry edges, source hashes and nonrestorable control epochs guard candidate activation. Failed candidate admission retains the current game. Campaign saves bind the entire world revision and restore complete active checkpoints without rerunning startup. Opt-in `engine.world_archive@1` also retains complete unloaded base scenes, including their loaded layers, with a 4 MiB aggregate budget; clock declarations rebase producer timestamps while local timers freeze. Current persistent groups and session resources win on reentry. Opt-in `engine.world_layer_archive@1` retains ordinary unloaded-layer entities, deletions and spawned descendants per base/source, with frozen component clocks and guarded, byte-bounded admission. Live shared resources and solver state remain authoritative; complete checkpoint witnesses validate the dormant records. Export packages all declared world members, including dormant additive layers, and their asset union. The [world guide](../architecture/worlds.md) defines authoring, inspection, session scenarios and the current bounds; [recorded world acceptance](../evidence/world-acceptance.json) covers 28 functional/content-integrity checks across Studio and the player on WebGPU/WebGL2, with raw player transport anomalies retained separately.

Two fresh-agent development tasks on frozen SDK `84c3c71` added Relay Annex and repaired a wrong mission edge. Both passed independent replay/save/export checks and all eight Studio/player browser runs; the Annex also passed two backend-specific physical Studio control runs. The [results](../evidence/world-evaluation-results.json) retain two prior zero-turn Git setup failures, one temporary-file scope deviation, five verified delivery anomalies, and the distinction between participant and coordinator browser evidence. This is a two-task development observation, not a general success-rate or full-protocol-clean claim; the [protocol](world-evaluation.md) records the scope.

A subsequent HTTP worker-pool fix prevents queued connections from waiting indefinitely behind keep-alive clients. The [follow-up verification](../evidence/world-acceptance.json) records 260 workspace tests, current native/Wasm campaign and legacy replay, and 28 Studio/player browser checks after that fix; it does not change the frozen agent-trial results.

Workspace crates separate generic engine behavior from example-game rules. `engine_core` wraps Bevy ECS storage with stable UUIDs, typed component/resource registration, plugins, ordered startup/tick systems, logical input actions (scalar/axis input channels, not a gameplay command layer), entity lifecycle, hierarchy matrices, snapshots and checkpoints. `engine_assets` independently parses bounded GLB nodes, skins, materials and animation data for native and Wasm consumers. `game_arena` owns the legacy arena rules. `engine_runtime` installs the application factory selected by a game project and provides validated save envelopes.

An `engine.toml` project has its own game crate and matching native/Wasm applications. `engine new --template game`, `build`, `dev` and `test` cover scaffolding, compilation, watch/reload and verification. Builds collect Cargo JSON diagnostics with source spans, fingerprint project/SDK source, lockfiles and declared compiler environment, stage payloads, and publish only coherent successful builds. The fingerprint does not discover arbitrary external inputs read by trusted build scripts. Compiled artifacts stay in each project’s `.engine/target`; sharing the SDK target can overwrite the unhashed `engine_web.rlib` and link two runtime registries. Cargo downloads remain shared, but a project’s first compile is cold. Simulation changes invalidate prior exact-checkpoint compatibility; compatible renderer/Studio changes retain it, while durable progress uses an explicit game-owned migration contract. Explicit dev/release profiles compile coherent native/Wasm pairs; the dev watcher uses incremental builds. Export retains preview selection while packaging release, verifies the compiled worker identity, and publishes Cargo-reported artifact paths. Applicable Cargo configuration and compiler/target environment participate in source identity. A failed compile leaves the previous successful application available. Read-only build status recomputes freshness independently for the selected publication and both retained profiles; an old release artifact is reported stale even while a current dev preview is selected. CLI/MCP project operations dispatch to the compiled native application, so discovery, validation and scenarios see custom types without modifying the engine.

[Project build settings](../architecture/build-identities.md#stable-project-build-settings) pin
Cargo parallelism in `engine.toml` (`[build].jobs`, default 2, range 1–64) across
builds, tests and device exports. Caller `CARGO_BUILD_JOBS` no longer changes
freshness; actual settings remain identity inputs. Status names bounded file and
configuration changes with hashed values and explicit rebuild arguments. The
repeatable existing-fixture check covers reuse and invalidation without adding a game.

[Dependency-aware builds](../architecture/build-identities.md) expose separate simulation,
authoring, presentation, editor, native and Wasm identities. Structured status
explains current source changes, compatibility and the required artifact work.
Studio-only edits package new web files with both binaries reused; a separate
`engine_render` crate permits renderer-only Wasm compilation; native authoring
changes rebuild the CLI worker and invalidate authoring guards while retaining
simulation identity. Cargo/include dependencies can promote excluded sources;
unsupported generators fall back conservatively. Immutable native/Wasm and full
browser-package verification precedes reuse. Studio reload compares its executing
script's publication stamp, independently of the selected service metadata.
Each integrity check derives browser, normalized-source and Wasm hashes from
one bounded package scan, without retaining hashes across checks. The warm
verification-loop helper measures all stages and rejects samples that compile
or omit required coverage; see [scripts](../../scripts/README.md).
Apple Silicon macOS authoring uses the SHA-256 library's CPU-detected accelerated
backend, preserving every source/publication check and the existing digests.
The [setup profiler](../../scripts/README.md#warm-verification-measurements) separates
source, identity, status and integrity costs without building a game.
Source scanning borrows lexical data, decodes only consumed include/import
literals and retains bounded Rust directive windows. A conservative prefilter
skips unrelated path variables; every observation still inventories and hashes
current files. Tests cover same-size/same-mtime edits, additions, deletions and
missing include files. The source benchmark compares complete build-input
digests, including dependency promotions and fallback decisions. The
[source-scan acceptance](../evidence/source-scan-acceptance.json) records the paired scan and
complete warm verification measurements, exact native/Wasm saves and negative
freshness controls, together with host-load and storage limits.
[Native feedback](../guides/native-feedback.md) provides an explicit dev-only compile and
supervised scenario route through CLI, MCP and HTTP. It reuses the project-private
Cargo cache, checks compiled identities and original source observations, runs
the existing assertions/save continuation, and leaves paired publication/selection
unchanged. Named batches compile once, pin all cases before execution, create a fresh
runtime per case and recheck the complete source set under one supervised worker
deadline. Repeated mode/path pairs share immutable preparation within the admission;
scene rechecks reread exact byte hashes and session rechecks retain graph/asset
validation. The declared test suite shares this path. Runtime state is isolated;
trusted Rust process-global state is shared.
Optional [native feedback screenshots](../guides/native-feedback-capture.md) render chosen
input boundaries through the shared native GPU/UI path, without a paired build
or export. Ordinary feedback remains CPU-only; capture opts into GPU dependencies
in the same private dev cache. Original source/assets and unchanged complete
state/save hashes bind the images. It does not establish Wasm or full device acceptance.
[Native authoring](../guides/native-authoring.md) extends this opt-in native build path to
focused discovery, validated source inspection, guarded single-scene apply and
authored UI layout batches. UI batches reuse the shared solver, require original
context/catalog/document guards and recheck the complete scene read set.
Original source/executable/context and catalog/document guards bind new writes;
exact retries use the existing durable scene journal. Neither native workflow
selects a paired browser publication.
The identity format changes once for legacy exact saves; it does not migrate
checkpoints. [Focused acceptance](../evidence/build-identities-acceptance.json) passes the
four-domain build matrix, exact checkpoint continuation/rejection, authoring guard
invalidation, failure/concurrent publication and real same-simulation Studio
reload/save continuation on both GPU backends. Measured results and limits are
recorded in [performance evidence](performance.md).

`engine_physics` integrates Rapier 0.36 with fixed/dynamic/kinematic bodies, rotated box/sphere colliders, gravity, mass, friction, restitution, CCD, contacts, sensors and ray queries. Capsule controllers add swept planar movement, grounded jumps, gravity, slopes, autosteps, snap and ceiling response. Bounded indexed triangle meshes support fixed collision geometry. Sensor events describe tick-end overlaps; sufficiently fast crossings of thin sensors can be missed. Checkpoints retain solver state. Bodies may be children of nonphysical prefab anchors with positive uniform composed scale and no shear. Physics updates local transforms from world poses and validates the cached relationship on restore.

[Kinematic commands](../reference/kinematic-commands.md) provide shared one-step world-pose
movement and teleport for ordinary 2D/3D kinematics. Bounded incarnation-pinned
queues retain pending work and solved motion receipts across pause and saves;
cancellation, supersession and authority changes are explicit. Target motion can
push dynamic bodies and then holds. `MoveAndCollide` additionally sweeps the admitted
collider at fixed orientation and returns actual travel, remainder and historical
hit identity/geometry. It respects masks, exclusions and activation, handles compound
gaps and uses reconciled stationary blocker samples. `MoveAndCollide` has no automatic sliding,
depenetration, relative-motion prediction, rotational sweep or platform carry policy.

[Motion tests](../reference/motion-tests.md) expose the same sweep resolution as a read-only
2D/3D query from an explicit hypothetical body pose. They preserve admitted collider
scale, compound offsets, masks and exceptions; results include travel, remainder
and historical hit identity. Queries never reconcile live edits, consume commands
or grant movement authority. Source incarnation checks reject expired/unreconciled
replacements. Repeated queries preserve complete snapshots/checkpoints.

[Collision-aware rotation commands](../reference/rotation-moves.md) add explicit `MoveAndRotate`
for ordinary 2D/3D kinematics. Angle-dependent bounded solver segments preserve signed
turns and approximate off-center pivot arcs using the actual COM paths checked by
rotation sweeps. Global planning budgets reject before movement. Retained segments,
impact geometry and angular progress survive saves. Other kinematic targets keep
their full-tick trajectories; blockers remain stationary samples, and subdivision
adds solver cost. No automatic dynamic prediction, carry or crush policy.

[Contact-aware movement](../reference/contact-motion.md) now allows certified separating and
tangential contact for turns, platforms and coordinated batches while retaining
later re-entry detection. Raw queries keep a conservative default. Explicit bounded
`Recover` applies only fully satisfied zero-velocity placement; unresolved receipts
publish no correction. Automatic/coupled recovery remains outside the contract.

[Platform commands](../reference/platform-moves.md) connect bounded collision-aware movement
to marked 2D/3D box supports. Capsule carry and swept pushes consume the resolved
path, with retained obstruction receipts and saved continuation. A blocked rider
does not automatically stop its platform; game policy reads the receipts. The
bridge requires resting authored velocity, a centered COM and bounded centered
turns; ordinary batches still exclude platforms.

[Coordinated kinematic batches](../reference/kinematic-batches.md) check 2..16 ordinary movers
against each other over shared bounded COM segments and stop the entire batch at
the earliest pair impact. Global work budgets and all-member endpoint checks reject
before movement. Pending member reservations, cancellation, historical receipts
and save continuation are explicit. Bodies outside the batch remain stationary
planning samples; this does not predict dynamic-body motion.

[Rotation-aware sweeps](../reference/rotation-sweeps.md) query two explicitly translating pivots
and signed fixed-world-axis turns, including a complete revolution. Shared 2D/3D
convex/compound results retain conservative proximity candidates, both impact poses
and world witnesses. Complete child-pair and contact-sample budgets are explicit;
exhaustion or numerical stalls fail instead of returning partial clearance. Initial
touch stops conservatively. Saved observations retain old incarnations without
resampling. The primitive is read-only and applies no collision response.

[Relative-motion queries](../reference/relative-motion.md) sweep two explicit fixed-orientation
translation paths over a common unit interval. Shared 2D/3D results retain both
impact poses, world witnesses/normals, compound child indices and incarnation pins.
Symmetric activation/sensor/group/exception filtering is explicit; complete child
work is bounded and errors never return a partial hit. Saved observations survive
replacement without resampling. This read-only pair primitive leaves collision
response to callers and does not change stationary-world command execution.

[Slide tests](../reference/slide-tests.md) add shared bounded 2D/3D sweep-and-slide planning
and explicit `MoveAndSlide` commands for ordinary kinematics. Retained contact planes
resolve wall/corner/crease residuals; ordered segments, limits and unresolved status
remain inspectable. Touch is distinguished from penetration without hidden recovery.
Queued execution supplies one solver endpoint, not per-segment dynamic impulses.
Saved plans replay their decisions without resampling live obstacles.

[Recovery tests](../reference/recovery-tests.md) add explicit read-only 2D/3D separation
suggestions with initial/final closest contacts per shape pair, compound-part
identity, bounded correction paths and unresolved status. Every final pose is
resampled; capacity failures cannot return partial success. Application remains
explicit, and existing motion/sweep queries do not recover implicitly.

[Rigid-body controls](../reference/body-controls.md) provide shared queued 2D/3D center and
point impulses, angular impulses, velocity replacement, persistent force/torque
replacement, clear and wake. Commands pin incarnations and retain receipts until
acknowledged; pause/inactivity defer execution. Complete saves preserve intent and
solver state without applying forces twice. Ordinary dynamic bodies are supported;
kinematic/controller adapters retain their own authority. Existing immediate 2D
helpers remain available.

[Owned body influences](../reference/body-influences.md) add bounded independent force/torque
contributions and per-body gravity vectors to both dimensional solvers. Source and
target incarnations, deterministic summation/priority, update/cancellation, sampled
inspection and exact saves are shared. Constant contributions allow sleeping;
changed intent wakes at the solver boundary. Spatial areas and force-at-point game
policy remain explicit consumers of existing primitives.

[Physics materials](../reference/physics-materials.md) add optional collider-wide 2D/3D friction
and restitution overrides with explicit average/min/multiply/max combination.
Independent fallback preserves legacy values. Material-only edits update in place,
refresh cached contacts and preserve no-op sleep history. Inspection and saves
retain resolved values and incarnation ownership; per-part materials and character
motor friction policy are outside this contract.

[Mass distribution](../reference/body-mass-properties.md) supports independent automatic/custom
centers of mass and rotational inertia in 2D/3D, including oriented principal axes.
Read-only inspection exposes resolved physical values; edits preserve pose and
velocities while waking effective changes. Collider rebuilds reapply overrides,
point impulses use the selected center, and saves validate authored/cache/backend
agreement. Custom values use physical units independent of visual scale.

[Body motion settings](../reference/body-motion-settings.md) optionally configure 2D/3D linear
and angular damping, world-axis translation/rotation locks, sleep policy and CCD.
Defaults retain existing behavior. Effective settings changes update dynamic bodies
in place; unchanged settings preserve solver/sleep history. Saved backend values
must agree with authored and cached settings. Controller/kinematic/fixed ownership
is excluded, and CCD remains a bounded solver capability rather than a guarantee
for arbitrary fast or sensor crossings.

[Pairwise collision exceptions](../reference/collision-exceptions.md) now provide bounded
2D/3D incarnation-pinned pairs, explicit removal and endpoint cleanup. They filter
solver contacts, CCD, sensor intersections and character movement/support; generic
geometric queries retain explicit exclusions. Requested and applied policy remain
separate through exact save restoration. Native/Wasm fixtures cover crossings,
replacement, sensors, sleep, pause and capsule/top-down movement.

[Structured contact observations](../reference/physics-contacts.md) optionally expose bounded
completed 2D/3D solver witnesses, canonical normals and measured normal impulses.
Typed next-boundary begin/persist/end notices preserve independent readers and
historical incarnations through saves. Sleeping impulses are unavailable; merged
solver contacts do not invent subshape provenance. These are solver observations,
not a damage/effect policy or exact time-of-impact API.

[Jointed mechanisms](../reference/physics-joints.md) add fixed, revolute, prismatic and spherical
impulse constraints on stable-ID entities. Hinges and sliders support bounded
force-based position/velocity motors and limits. Registered output exposes scalar
position/velocity, positional constraint error and enabled state. Endpoint references
remap through prefabs; body replacement rebinds affected joints while preserving
unchanged solver history. Checkpoint validation checks backend membership, handles,
configuration and derived observations. `examples/physics-joints.scene.json` is the
four-mechanism lab. Later mechanism extensions add explicit rope limits and
latched solver-impulse breakage; multibody articulations remain outside the contract.
The [joint acceptance record](../evidence/physics-joints-acceptance.json) retains the Rust
checks, four exact native/Wasm fixtures, an actively failing numerical negative
control and reviewed captures from both desktop browser backends.

[Physical characters and vehicles](../reference/physical-characters.md) add a full standalone-rig
ragdoll adapter with separate physical bodies, queued handoffs and captured-pose
recovery, plus bounded ray/sphere/cylinder suspension contacts with solver traction/braking, explicit gears/clutch, wheel angular dynamics, open/limited-slip/locked differentials and
reaction on dynamic ground. Physical, pending and mid-recovery saves, zero-time
reconciliation and complete native/Wasm continuation pass engine-only fixtures.
Contact-gated COM/orientation balance assistance, three-case recovery selection and read-only bone-segment collider fitting now extend the adapter. Graph/IK ownership and independent deformable wheel-body simulation remain outside its bounds; opt-in convex tire volumes provide suspension queries.

`engine_features` provides anchored prefabs, fixed-tick transform/material animation, resource-bound game UI, deterministic audio transport, keyboard/mouse/gamepad/world-pointer input maps, bounded weighted grid navigation and symmetric line of sight. Named skeletal clips animate ordinary joint entities with rest poses, markers and interrupted crossfades. Authored state machines map typed parameters to clips with deterministic priority/order, and expose current/previous state, transition index, reason and change tick. [Follow/orbit cameras](../reference/cameras.md) support authored perspective or orthographic projection and retain their smoothed target, angles and projection settings through checkpoints. Opt-in `PhysicsCameraPlugin` resolves a sphere sweep against physical geometry and retains its hit and distance; it excludes declared entities and sensors. Atomic batch spawn admits mutually referencing groups. Responsive UI adds a shared Rust tree of row, column, overlay and grid containers, wrapped flows, pixel/percentage/weighted-fill/auto sizes, min/max constraints, padding, alignment, clipping and scrolling. Opt-in literal rich spans use bundled font metrics for intrinsic sizes and line breaks; the browser preloads identical font bytes before candidate admission. Existing anchors retain their geometry. The browser applies resolved rectangles and maintains focus and independent pointer capture; Rust maps virtual hold/stick samples to named actions. Layout, scroll and focus are presentation observations, not checkpointed gameplay state. Prefab child identities derive from instance and template-local UUIDs. Explicit overrides survive compatible source updates. Source archives and durable operation decisions make retries recoverable; rebase rejects untracked edits and stale override targets. Source updates and instance propagation remain separate guarded operations.

[Scene sequences](../reference/sequences.md) add registered typed properties across stable-ID entities,
including transforms, materials and shader parameters, lights, cameras and UI.
Parallel tracks use explicit easing and captured-base weights; named sections,
looping, pause, seek and skip share checkpointed playback. Ordered audio, particle,
trail and marker cues have explicit seek policies. Trail cues control
play/pause/drain/break/restart without inventing intermediate history on seeks. CLI/HTTP/MCP discovery and preparation
return original publication guards; detached Wasm previews omit game callbacks.
Declared property ownership rejects physical movement and competing writers.
This is bounded property sequencing, without nested timelines, automatic camera
cuts, arbitrary component mutation or blending between competing sequence owners.
See [recorded sequence acceptance](../evidence/sequences-acceptance.json) for verification scope.

[Prefab composition](../reference/prefab-composition.md) adds bounded nesting, single-parent
variants, typed named parameters and field provenance. Sources pin their complete
dependency closure; explicit parent repinning and scene rollout remain separate.
Flattened ownership preserves stable entity identities and legacy flat revisions.
Read-only CLI/MCP/HTTP inspection and preparation return exact publication guards;
queries expose inherited content as resolved projections. Dependency-aware tested
rollouts retain parameters and overrides, reject untracked edits, and report
unchanged pins explicitly. This excludes a visual variant editor, automatic
repinning, atomic source-and-scene publication and scripted parameter expressions.
See [composition acceptance](../evidence/prefab-composition-acceptance.json) for current evidence.

[Animation modifiers](../reference/animation-modifiers.md) add explicit conditioned multi-leaf
event streams with deterministic marker merging; physics-independent sampled
world foot locks over two-bone IK; ordered aim, copy-rotation and rest-relative
XYZ Euler limits; and bounded GLB morph target/weight-curve import with mesh-local
weight playback and frozen crossfades. Foot contacts are supplied by an application
or physics integration, and do not infer ground geometry. Constraints cannot undo
IK positional authority. Morph clocks are explicitly independent of skeletal
controller clocks. Source target count, captured inputs, output reconstruction,
paused controls and saved continuation are validated. Feature reconciliation
initializes only new closed entity fragments without advancing retained clocks.

The Rust wgpu renderer supports WebGPU/WebGL2, perspective/orthographic cameras, depth, GGX directional and point/spot/rectangular lighting, directional/local shadows, fog and tone mapping. Primitive and imported GLB UVs sample PNG/JPEG material maps with color/data roles, UV0/UV1 selection and per-map transforms; occlusion affects ambient light only. Color textures use sRGB decoding and linear-light mipmaps. Embedded GLB textures retain supported sampler/filter/wrap semantics. GPU skinning uses up to 64 source-ordered joints and four normalized influences per vertex; color and shadow passes share each actor’s palette. CPU morph targets apply before skinning and share vertices across color, every shadow pass, bounds and triangle picking. Explicit distance LOD selects the same representation for these passes, while compatible opaque geometry instances batch automatically. Legacy reflected/sheared static imports keep their baked path, while malformed character data is rejected. Picking, bounds and translation gizmos use exact world matrices, including visual hierarchy shear. A separate instanced 2D pass renders atlas sprites and tilemaps with alpha blending in linear light. Each view conservatively culls sprite bounds and 16×16 tile chunks before expansion/upload; per-view work counters expose the reduction while picking, source budgets and asset admission remain complete. See [culling contracts](../reference/sprites.md#camera-visibility-and-rendering-cost) and [measurements](performance.md#sprite-and-tile-camera-culling--2026-10-11). Stable layer/depth/UUID ordering preserves transparency across texture/filter batches. Authored 2D cameras provide deterministic framing, CSS-pixel UI insets that preserve board visibility across aspect ratios, and inverse pointer projection.

The [Engine Lab](../../examples/engine-lab/README.md) is a separate application for
[dedicated 2D physics](../reference/physics2d.md), [animation blend graphs](../reference/animation-blending.md),
[translation/yaw root motion](../reference/root-motion.md), [explicit retargeting](../reference/retargeting.md),
[two-bone IK](../reference/ik.md), and [materials/local lights](../reference/materials-lighting.md). Its controls live in the game
crate; scene publication and asset imports use guarded public project operations.
New material fields expose repairable field diagnostics, while light limits, blend
ownership and physics authority are enforced during authored and runtime validation.
[Milestone evidence](../evidence/development-milestone-acceptance.json) records exact native/Wasm
continuation, the lab's forty browser checks across both GPU backends, and review fixes.
[Material evidence](../evidence/materials-lighting-acceptance.json) separately records pixel
counterfactuals and the normal-map defect caught by the first GPU run.
[Movement and animation evidence](../evidence/movement-animation-acceptance.json) records the
next pass: capsule/tile movement, additive layers, translation root motion, exact
replays and 68 functional checks across both browser backends.

Studio connects these systems: persistent scene/component edits, raw custom-component JSON with discovered schemas, mesh/texture/audio import, atomic character preparation/application, prefab capture/placement/update, undo/redo, separate edit/play worlds, build diagnostics/reload, native scenario comparison, UI, Web Audio and IndexedDB save slots. Game input mapping executes in Rust. Save files and slots restore complete validated state, including physics and feature transports, then pause for inspection. A static export runs the same compiled game factory and assets.

`examples/workshop-game` is an independent Kinetic Workshop game with its own Rust gameplay plugin, parented marble prefab instances, physics launch/scoring, animated gate/beacon, UI counters/button, keyboard/gamepad bindings, textured assets and an original WAV chime. It exercises the project boundary rather than adding more game rules to the engine.

Its [timed ability authoring trial](timed-ability-trial.md) adds a saved Focus
ability using existing timers, pause, input and bound UI. Eleven declared
native/Wasm scenarios and a separate WebGL2/WebGPU development-browser proof
cover the original game and ability. The trial also repaired stale/unbuilt
source-only inspection without claiming custom registry validation.

`examples/tactics-game` is Lumen Tactics: a three-mission turn-based campaign with two unit roles, action points, weighted movement, line-of-sight attacks, paced enemy turns, victory/defeat/restart, input controls, UI, audio, and complete saves. All game rules live in its independent Rust crate. Its campaign playthrough uses real logical inputs and clears all three missions; native and Wasm compare complete state, including save continuation during movement and enemy turns.

`examples/action-game` is Signal Run: a hub and two separately authored missions in an independent third-person action game with capsule movement, sprint energy, jumping across a real gap, triangle-mesh ramps, stairs, sentinel combat, three relay checkpoints, defeat/restart and extraction. The dispatch hub unlocks Relay Yard after District completion, with portable progression and fresh local objectives on re-entry. Its character authoring pipeline prepares licensed CesiumMan geometry, skin and imported locomotion; idle is a rest pose and jump/pulse are original poses on the imported joints. An authored animation machine maps the game’s motion parameter to those clips. Game rules remain outside engine crates. Scene, character and original ramp/sound changes go through guarded public MCP operations. [Prior recorded acceptance](../evidence/action-game-acceptance.json) covers the six-joint articulated placeholder, including five scenarios, exact native/Wasm state and both desktop GPU backends. [Character acceptance](../evidence/character-acceptance.json) separately records the imported scene: all five exact native/Wasm scenarios, actual WebGPU/WebGL2 full missions, physical controls, and standalone UI save/reload/restart. Prior evidence is not relabeled as new-character evidence.

Exports contain a dedicated standalone player and an explicit runtime allowlist, excluding Studio source, authoring controls and project API probes. Runtime image/mesh/audio loads verify content hashes before import/decode. Player lifecycle pauses on suspension and reports overload rather than silently dropping active simulation time. Named standalone Save/Load controls use browser-local IndexedDB with the same validated save envelope. Candidate restoration, assets and draw admission complete before replacing the current runtime; successful loads pause. An explicit UTF-8 project `CREDITS.md`, bounded to 64 KiB, is included and hashed on export. GitHub Actions runs SDK checks plus independent game build/test/conformance/export/player smoke jobs. See [performance methods and measurements](performance.md) for measured evidence and its limits.

Separate [durable progress saves](../architecture/progress-saves.md) let games migrate domain state across compiled releases and seed typed resources before fresh startup. Signal Run and Lumen Tactics each pass an explicit compiled v1-to-v2 fixture upgrade with exact native/Wasm receipts and resumed state. Studio and standalone player save/inspect/load flows passed real browser checks. [Progress acceptance](../evidence/progress-saves-acceptance.json) records the evidence, including the 12-idle-tick continuation bound and unchanged strict full-checkpoint rules.

Optional [Windows/macOS exports](../guides/desktop-exports.md) default to the complete
standalone player inside a Rust system-WebView window. Shared CLI/MCP/HTTP and
Studio options expose native target availability, explicit application identity
and launch receipts. Verified payloads and app-scoped native save slots survive
relocation and relaunch. Host-only builds produce an unsigned macOS `.app` or
Windows portable executable folder; signing, notarization, installers and
auto-updates remain outside this scope.
[Acceptance](../evidence/desktop-export-acceptance.json) records local macOS package/integrity
and a real arm64 Mac WKWebView render/save/relaunch with identical snapshots and
saved JSON across distinct loopback origins. Windows shell/CLI cross-target checks
pass; that WebView acceptance does not establish actual Windows execution,
OS input or audible output. GitHub native jobs remain blocked by account billing
limits.

The [native desktop player](../guides/native-player.md), selected with `--backend native`,
links the same Rust game factory and `engine_runtime` to the shared wgpu renderer.
It adds keyboard/mouse/controller mapping, bounded shared-layout UI painting, CPAL clip/stream
output and native quick-save/load. Native packages contain game content without
the browser runtime, although export currently stages through the common web
exporter first. [Native segmented streaming](../reference/audio.md#native-desktop-streaming)
uses bounded background decoding, source-phase windows and saved logical clocks.
[Native DSP](../reference/audio.md#native-desktop-dsp) supports high/low-pass filters, stereo-linked
compression and shared resolved box/physics occlusion. Independent audio speed,
reverb and rooms remain unsupported. The [macOS acceptance](../evidence/native-player-acceptance.json) records real
Metal window execution, audio callbacks, disk-save relaunch and 26 exact Wasm
simulation states. A separate OS keyboard/mouse check covers movement, UI,
save/load, camera preservation and pause/resume. Public native exports and the
existing WebView route have separate package/relaunch checks. These results do
not claim Windows execution, pixel/audio-sample parity or a speedup. See the
contract for commands and per-build evidence limits.

[Shared resource loading](../architecture/resource-loading.md) adds a host-only Rust ownership
ledger used by browser byte loading and native worker decoding. Active/candidate
pins, encoded/decoded reservations, bounded concurrency, cancellation settlement
and explicit retries preserve source scenes during admission. Native packages
retain documents instead of every asset/PCM payload. Native mesh/texture transfers
use private staged resources, a 2 MiB per-turn byte cap and a 2 ms soft yield target;
allocation and material compilation remain nonpreemptible. Browser GPU/audio
budgets remain separate. The three-scene helper
checks native/Wasm continuation and resource lifetimes; it does not establish
process RSS, seamless streaming or Windows execution. The [completed macOS closeout](../evidence/native-verification-closeout.json) verifies current native presentation, staged transfer bounds, cancellation, exact Wasm continuation and packaged save/relaunch. The original [resource record](../evidence/resource-loading-acceptance.json) and [staged-upload record](../evidence/gpu-upload-acceptance.json) retain earlier attempts and browser stress measurements.

Native terrain/tile page delivery now uses the shared ledger with a separate
two-worker, 8 MiB encoded/8 MiB decoded pool. Complete guarded candidates retain
terrain edits, physics and world tickets across residency changes and restore.
Required-page boundaries hold ticks; cancellation pauses active requests until
explicit resume. The small fixture passes headless native traversal, cancellation,
eviction and save continuation plus exact Wasm replay and real WebGPU/WebGL
rendering. The [completed macOS closeout](../evidence/native-verification-closeout.json) also
passes real native presentation, cancelled delivery and disk-save continuation.
See the [page contract](../architecture/resource-loading.md#native-terrain-and-tile-pages) and
[original evidence](../evidence/native-pages-acceptance.json).

[Focused application discovery](../guides/discovery.md) exposes bounded catalog search and
exact descriptor/JSON-pointer lookup through CLI, MCP and HTTP. It uses the
selected game's registered components, resources, actions and scheduled systems,
plus shared operation request schemas. Catalog-bound cursors and optional detail
guards reject mixed observations. It requires a current selected build without
compiling, scanning scenes or running game startup. Legacy full-schema APIs and
the MCP tool list remain available; component descriptors are not automatically
JSON Schema, and discovery does not infer missing gameplay behavior or coverage.

[Authored project queries](../guides/project-query.md) now expose deterministic pages of
entities and declared asset consumers through one CLI/MCP/HTTP operation. Exact
paths, all-of registered component filters, canonical JSON equality/existence
predicates, selected fields and explicit prefab ownership reduce full-document
inspection when the requested result is smaller. Pages pin the complete authored
inventory and selected validation/runtime catalogs; original observations can
continue into asset preparation and complete-read-set project transactions.
Queries never compile, run startup, recover pending decisions or mutate authored
sources. This is still a bounded rescan of at most 64 documents, not a persistent
index or arbitrary relationship inference. The proof command is
`python3 scripts/check-project-query.py --output NEW_DIRECTORY --export`.
[Acceptance evidence](../evidence/project-query-acceptance.json) records all ten Tactics atlas
consumers, stale observations, guarded reimport, exact native/Wasm continuation,
and an exported-player rendering/save smoke check. Its single-field lookup used
2,920 reply bytes versus 163,478 for full-scene inspection; the consumer lookup
plus complete guards used 12,388 bytes in two calls versus 14,063 in one full
inspection. These are fixture measurements, not a general agent productivity claim.

[Executable change plans](../guides/changes.md) now pin a complete query observation,
read guards, proposed scenes and fixed named scenario cases before publication.
The shared CLI/MCP/HTTP operation prepares immutable candidates, evaluates fresh
baseline/candidate runtimes in supervised processes, exposes bounded differences
and optional full bundles, and publishes exactly the passing tested writes through
the project transaction journal. Original inventory/catalog/document guards reject
intervening edits; exact request retries retain recorded outcomes. Authored scenes
remain unchanged during preparation and evaluation. This covers scene content
against the selected compiled application, not candidate Rust compilation or an
inference that native simulation establishes browser rendering or game quality.

The [change-plan acceptance record](../evidence/change-plans-acceptance.json) retains two
private-game proofs, 12 passing native baseline/candidate runs, failed/stale
publication rejection, exact publication/retries and grouped undo. Ten matching
Wasm/browser captures cover both preview sides on WebGPU/WebGL and the candidate
campaigns on WebGPU, including Signal Run's complete session save. The earlier
765-test workspace run and final 275-test CLI run plus explicit fault test are
reported separately. Initial native/capture failures remain recorded; these
fixed cases make no performance, productivity or game-quality claim.

Manifest-backed plans now require an original observation of every declared
regression scenario in `engine.toml.tests`. Source-only suite discovery returns
compact membership/revision summaries; preparation pins the exact manifest and
test bytes, runs all declared cases plus explicit additions, and checks those
sources again before publication. Scenario edits reject publication independently
of build freshness. Compact UTF-8 source overlays preserve exact authored bytes
and legacy plan readability within the existing artifact bounds. This covers
declared scenario tests; it does not run candidate Rust tests or infer missing
coverage.
The [suite acceptance record](../evidence/change-suites-acceptance.json) records all eleven
declared tests across both games plus two previews, 26 passing baseline/candidate
runs, stale-test conflicts with fresh builds, a failing mandatory regression,
publication/retry/undo and five matching Wasm/browser captures. It distinguishes
the frozen gameplay proof from later diagnostic-bound verification.

Long change evaluations can run as durable background jobs through the same
CLI/MCP/HTTP operation. Status reports completed case-side runs and current work
while generation-guarded controls cancel or resume the job. Resume preserves
completed results and runs untouched sides; admitted work without a durable
result becomes failed interruption evidence rather than being replayed. Exact
control retries retain their original acknowledgment, and publication still uses
the existing fixed-evidence and source guards. See [background evaluations](../guides/changes.md#run-a-background-evaluation).
The [job acceptance record](../evidence/change-jobs-acceptance.json) covers all five declared
Tactics scenarios plus preview on both sides, 2,408 native ticks, observed live
status, guarded publication/retry/undo, and subprocess cancellation/death recovery.
Its test counts distinguish the earlier broad CLI run from final focused checks;
it does not add browser or performance evidence.

[Tested prefab rollouts](../guides/prefab-changes.md) derive all scene writes for one
explicit observed source through `change.prepare_prefab_rebase`. Authenticated
historical baselines and the existing pure rebase preserve stable IDs, placement
and explicit overrides; any conflicting instance rejects the entire preparation.
The complete original inventory and mandatory regression suite feed the ordinary
candidate, background job and grouped publication contracts. Sources remain
unchanged read dependencies. This adds explicit project-wide propagation, not
nested prefab authoring or live-state migration.
The [rollout acceptance record](../evidence/prefab-changes-acceptance.json) retains 339 passing
CLI tests, the final focused checks and a compiled two-scene Tactics proof: all
five mandatory regressions pass on both sides, both new-value previews pass on
the candidate and intentionally fail on the baseline, and exact publication,
retries and grouped undo succeed. Its 2,292 native ticks add no GPU or general
agent-productivity evidence.

Tracked source assets now have stable authoring recipes and immutable runtime
content hashes. Shared CLI/MCP/HTTP operations inspect bounded declared component
dependencies, prepare three-way merges against generated baselines, and atomically
publish recipe/scene changes through mixed project transactions. Compact reports
include exact changes and full-candidate hashes; large payloads are opt-in.
Indexed/skinned imports require explicit character ownership; incompatible node
or palette changes, competing edits and linked prefab mutations fail explicitly.
Copy texture imports preserve atlas dimensions. See [asset pipeline](../reference/asset-pipeline.md)
for scope, [acceptance](../evidence/asset-pipeline-acceptance.json) for evidence and
[agent-first architecture](../architecture/agent-first-architecture.md) for the
authoring direction. This does not add automatic prefab propagation, custom-field
reference inference or arbitrary rig remapping.
The earlier isolated Signal Run and Lumen Tactics updates preserve their authored content,
pass full native/Wasm campaign comparisons and same-build save continuation, and
render as fresh browser exports. Signal uses three independent scene recipes;
that Tactics proof additionally updates its game-owned campaign texture through an
explicit guarded edit. Those historical proofs do not establish the later plugin
declaration workflow.

[Typed component asset declarations](../reference/asset-dependencies.md) now let game plugins
register mesh, texture and audio references with bounded literal-field, array-item
and map-value traversal. One registry resolver supplies validation, dependency
inspection, reimport bindings and export closure; declarations and limits enter
catalog identity. Built-in dormant particle/audio references use this same path.
Lumen Tactics declares its campaign texture and sound, and its updated proof
harness binds the texture in the same atlas recipe rather than applying a separate
repair. This covers authored component data, not resource defaults or arbitrary
runtime asset choices. [Acceptance](../evidence/asset-dependencies-acceptance.json) records
701 workspace tests, both compiled native/Wasm fixtures and real browser export
checks. The guide gives reproducible commands; earlier acceptance records retain
their original scope and are not relabelled as new evidence.

[2D character platforms](../reference/platforms2d.md) add explicit translating support,
character-only one-way landing/drop-through, support UUIDs and swept carry
receipts. A persistent blocked-carrier observation prevents rising prescribed
lifts from forcing riders through ceilings. The [acceptance record](../evidence/platforms2d-acceptance.json)
includes 850 workspace tests, exact native/Wasm solver comparisons and a complete
585-tick Engine Lab summit route with zero falls. That record covers the earlier
box-platform contract. Rotating platforms, global one-way rigid-body collision and
moving-obstacle CCD for non-riders remain outside this contract.

The [2D mechanisms course](../reference/mechanics2d.md) adds explicit convex polygons and
compound colliders, read-only shape sweeps and bounded overlap queries, and
checkpointed fixed/hinge/slider/soft-spring joints. Query results expose world-space
witnesses, distance and initial overlap without stepping the solver. Named tile
definitions now project convex slopes and character-only one-way tops through the
guarded tile operation. Adjacent one-way cells form stable support runs, so dropping
through one ledge preserves other rows and solid geometry in the same map. The Lab
owns projectile, melee and target rules; engine code owns geometry, filtering and
solver state. The linked guide describes the new proof routes separately from
earlier platform acceptance.

## Agent-first contracts

Native `engine profile`, MCP `engine_profile` and HTTP `/api/profile` measure the normal scene/session scenario path with named system and validation timings, bounded statistics, source/build/workload provenance, assertions and exact comparison against an uninstrumented reference. They require an already fresh selected build and never compile or select one. See [the profiling API](../guides/performance-api.md). Studio and player expose bounded browser/runtime profiling with explicit clock accounting and lifecycle scopes; measurements are excluded from game state.

Play presentation interpolates local transforms, joint palettes and follow cameras between fixed ticks, preserving composed hierarchy shear. Restore, scene activation, topology changes and explicit teleport hints snap history. Simulation, collision, saves and replay use the original fixed-tick state. Typed animation validation reuses decoding only within each validation call; all validators still execute. Eligible built-in navigation state can use a [typed live-validation projection](composition-scaling.md#live-validation-projection--2026-10-26) under explicit callback read contracts; custom/full-scene consumers retain JSON fallback, and public scenes and saves remain complete. Saved candidates reuse pinned authored data and skip fresh-game startup, while retaining checkpoint validation and separate live ownership.

[Batched authored UI inspection](../reference/ui.md#batch-authored-observations) accepts 1..16
guarded observations over one project lock, dispatch and per-scene admission.
CLI, MCP and HTTP share complete single-query results, 64 KiB request and 8 MiB
response bounds, and all-or-error failures. Verification batches viewport checks
without removing cases or diagnostics; no persistent result cache is involved.

The read-only `engine ui-layout` / `engine_ui_layout` / `/api/ui-layout` operation resolves authored geometry at a requested viewport without running startup, returning source revisions, clipped rectangles, scroll bounds, focus order and bounded diagnostics. Wasm uses the same solver against current live UI; optional native virtual-control samples use the same Rust mapping. Neither query advances simulation.

[`engine play`](../../README.md#play-without-the-editor) launches the manifest entry
scene in the native desktop player by default; `--target web` serves the standalone
browser player. Both reuse release export, preserve the selected development
preview and omit Studio. Native play keeps one owned package and a per-project
lease; browser play removes staging before readiness. Sessions do not watch edits.

CLI, loopback HTTP, MCP and Studio share project operations. Agents can discover custom schemas/catalogs/actions, edit stable entity/component addresses, import assets, author/version prefabs, compile game code, inspect diagnostics, run assertions, undo and export. Browser `engineStudio` adds development-only controlled stepping, physical-input mapping, host-state observation and validated save/load; standalone play does not expose this bridge.

Scene edits supply exact-byte document revisions, the authoring-schema catalog identity and operation preconditions. The separate runtime catalog includes compiled simulation identity for checkpoint/save compatibility; native authoring provenance changes validation guards independently. Full candidate validation precedes commit. The scene journal retains before/after bytes and a durable decision; retries return the same receipt and undo uses a guard. Prefab source operations similarly preserve request identity and reject ambiguous third-party changes. Pending browser transactions retain the original request and known receipt in project-scoped session storage.

[Project transactions](../guides/project-transactions.md) add guarded groups of scene documents through `Project::transaction`, CLI `transact`, MCP `engine_transact` and HTTP `/api/transact`. Creation, replacement and deletion validate one candidate overlay with every consumed world member guarded. One durable decision, exact retries and grouped undo cover the writes. Cooperating Project readers use a shared project lock and finish pending decisions before observing the group; raw filesystem readers do not have that guarantee. Recovery verifies archived bytes and the complete read set without rerunning plugins from a changed build. Rust/build files and prefab source archives remain separate.

The [tooling acceptance record](../evidence/campaign-tools-acceptance.json) retains workspace and fault/recovery checks, the 1,813-tick native/Wasm campaign comparison, 14 debugger capture checks across WebGPU/WebGL with exact full-state verification, and seven generated-project/cache-isolation checks. It also retains the initial larger debug request's deadline failure.

The [campaign agent results](../evidence/campaign-agent-results.json) report two fresh participants on frozen SDK `5153dc8`, separately from the earlier trials. Canal Loop creation passed eight independent headless gates, all four Studio/player browser configurations, and both Studio backends' physical mission entry, return and save UI checks. The audited credit repair passed the original campaign and four browser configurations, but its longer independent replay timed out. A separately recorded unchanged serial diagnostic also timed out, leaving full repair replay/parity unverified. The repair helper also wrote temporary scratch outside its assigned project; no clean protocol claim is made for that attempt. Both attempts remain in the denominator, with participant claims, coordinator checks, technical image reviews and limitations reported separately. Physical standalone Canal traversal and human enjoyment remain unverified; the [protocol](agent-campaign-evaluation.md) defines the exact required scope.

Scenarios apply named actions and evaluate JSON-pointer assertions over registered state. Reports include actual/expected values, pass/fail, completed tick, seed, revisions, catalog, state hash and faults. Check `passed`, independently of transport `ok`. Code compilation errors expose source spans; they are not represented as gameplay assertion failures.

Cargo execution and service supervision have separate modules with named contracts. Rust test failures retain bounded assertion output, compiler spans and the attempted phase; byte counts, truncation and read errors remain explicit. Successful build/status responses carry compact capture metadata instead of raw compiler streams. On Unix, service startup errors preserve the child's diagnostic inside the supervisor error; bounded pipe draining avoids waiting indefinitely for inherited descriptors after the direct child exits. Other platforms retain inherited stderr and explicitly report that capture is unavailable. The [agent quickstart](../guides/agent-quickstart.md#read-failure-evidence) describes those envelopes, command discovery, build effects and observation shapes.

The [debugger](../guides/debugger.md) adds isolated paused experiments through `Project::debug`, CLI, MCP, HTTP and Studio. Scene mode pins one source; session mode pins the complete world, per-document revisions and campaign state. Both pin seed and executable identity, supervise game callbacks with external deadlines, retain bounded selective state/event traces and opt-in per-system watched-field boundary differences with byte-bounded whole-record pagination, stop at the first failed invariant, and compare replay hashes from tick zero onward. Campaign traces report session/local ticks, active scene and transition sequence; checkpoints and replay preserve progression across transitions. Controller tokens, generation/tick guards and durable admission/final receipts prevent stale or uncertain retries from executing another step. A crashed coordinator leaves a fault receipt and last-good checkpoint. Large failure details are explicitly truncated; receipts stay bounded. Evidence bundles and browser frames carry complete pinned state. Static Wasm restoration skips startup, and browser capture compares the complete matching state before and after rendering without advancing ticks. Historical builds lacking these bindings fail explicitly.

The 2D content pipeline adds named sprite frames and fixed-tick clips with
frame/marker/loop/finish events, pivots, UV flips and exact checkpoint restoration.
Playback changes the read-only render projection while authored sprites remain
unchanged. Named level maps own their visual tilemap and fixed 2D collision
projection; partial edits fail validation. CLI/MCP/HTTP and Studio share isolated
sprite previews, tile inspection, paint/fill/rectangle operations, reusable room
stamps, original guards, existing apply/retry and undo. Engine Lab includes a
playable courier level and Lumen Tactics uses animated role templates. See
[sprites](../reference/sprites.md), [tilesets](../reference/tilesets.md), and the
[acceptance record](../evidence/content2d-acceptance.json).

## Current boundaries

The gameplay/UI/2D-lighting expansion adds [typed behavior composition](../reference/behaviors.md),
[checkpointed UI controls and explicit localization](../reference/ui-controls.md), and
[opt-in 2D illumination with polygon shadows](../reference/lighting2d.md). These capabilities
share ordinary guarded scene authoring. Behavior preparation is read-only; UI
input commits in Rust; lighting never changes physics or picking.

The [acceptance record](../evidence/gameplay-ui-lighting-acceptance.json) records passing
focused checks, native/Wasm comparisons and both browser rendering backends.
That historical native attempt was incomplete: worker deadline assertions failed
and later test/export processes stalled before `main`. Subsequent evidence covers
[WKWebView stress playback and save/relaunch](../guides/desktop-exports.md#packaged-performance-on-macos),
the [native macOS resource/UI/audio/save closeout](../evidence/native-verification-closeout.json),
and [native feedback capture with packaged-player regression](../evidence/native-feedback-capture-acceptance.json).
These records cover their specific fixtures and builds; later Windows DX12 native
player, co-op, hot-reload, and Wave 14 release benchmark verification are recorded
in [native player](../guides/native-player.md), [multiplayer](../architecture/multiplayer.md), and
[performance evidence](performance.md), and do not substitute for full-campaign
acceptance of every game.

| Area | Current contract and limit |
| --- | --- |
| Game projects | Trusted Rust, scaffold layout `game/`, linked into matching native/Wasm applications. No binary plugin loader or live state migration. Code reload starts a fresh runtime. |
| Executable change plans | Immutable scene candidates, complete original query/read guards, fixed baseline/candidate cases and supervised evaluation. Publish only the stored passing candidate through the transaction journal. Full browser/replay evidence is opt-in. No candidate Rust compilation, prefab source writes, asset-byte edits, automatic test generation or proof of untested gameplay. See [change plans](../guides/changes.md). |
| Authored queries | 64-document/64 MiB complete source inventory, 10,000 directory entries and declared reference edges; 64 KiB requests/replies, 1–100 complete rows per page (default 25), at most 16 all-of components, 16 predicates and 32 selected fields. New or nonmatching documents stale the observation. No persistent index, live-state query, code/resource-default asset inference or automatic prefab propagation. See [project queries](../guides/project-query.md). |
| World lifecycle | At most 64 scenes/256 directed edges, one active world and one prepared replacement. Up to 16 additive layers share ECS and physics; explicit focus regions drive guarded loads/unloads with hysteresis. Namespaced source UUIDs, up to 256 persistent entities, original-source save identity and zero-delta plugin reconciliation are validated. A pinned bundle is limited to 64 MiB and each scene to 8 MiB. Browser hosts prefetch declared render assets for outgoing destinations and eligible layers into a 64 MiB encoded-byte/reservation cache (two speculative downloads, 32 MiB/asset, 4,096 entries), including validated material-program texture dependencies. Readiness/failures are observable. Hosts stage up to 16 decoded assets/16 MiB source and one target configuration across yielded turns, with active-resource retention, cancellation and live device-readiness checks. Final simulation preparation/admission still freezes at the guarded transition; a single decode/upload is nonpreemptible. Opt-in bounded archives retain ordinary unloaded-layer state. [Offscreen models](../reference/background-regions.md) advance up to 32 declared reduced typed region states on fixed-tick cadence, with candidate-isolated entry flush and exact session saves. Archived ECS/physics do not run offscreen; remote content remains bounded. Isolated debugger checkpoints retain complete session state; debugger artifacts are capped at 128 MiB and ordinary replies at 64 KiB. |
| Hold interactions | Opt-in serializable Rust helper with 1–216,000 held ticks, independent release/ineligibility policies, explicit reset and once-per-cycle completion. World-point proximity utility and complete plugin/HUD/pause/checkpoint example; exact native/Wasm verifier. No automatic target selection, rewards, component registration or browser UI. See [interaction patterns](../reference/interaction-patterns.md). |
| AI perception | Optional32 sensors/128 targets, explicit local sight cones, filtered2D/3D physical occlusion,64 next-tick gameplay sounds,16 ranked memories per sensor and linear awareness decay. Registered behavior conditions read producer-owned prior-tick observations. Replay-validated saves preserve pending delivery and last-known positions; no device audio feedback. See [perception](../reference/perception.md) and opt-in [sight budgets](../reference/perception-budgeted.md). |
| Gameplay behavior | Up to 128 owners, 32 states/128 transitions per owner, typed scalar parameters and explicit entity bindings. Registered Rust commands/conditions, input edges, timers, next-tick signals, sequence/animation occurrences, 2D/3D navigation request/status adapters and optional 2D/3D contact/sensor subscriptions (256 pairs per dimension); one transition per owner per tick. State, pending signals and decisions are checkpointed. CLI/MCP/HTTP inspection and preparation retain original publication guards. Optional parent/default-child hierarchies (depth8) retain parent timers and inherited transitions. Separate bounded memory behavior trees (32 nodes/depth8) reuse typed capabilities, task statuses, cancellation, timeouts and complete saves. Guarded reactive selectors/sequences cancel displaced work before replacement; cooperative parallel all/any nodes latch completion and cancel remaining tasks. Independent top-level groups add 1..4 named FSM regions with aggregate graph bounds, separate clocks/parameters, authored serial ordering and next-tick targeted signals. No arbitrary expressions or nested orthogonal regions; physics/navigation-specific commands stay in optional plugins. See [behaviors](../reference/behaviors.md). |
| UI controls/localization | Shared browser/native [world-anchored roots](../reference/ui.md#world-space-roots) and read-only numeric [progress fills](../reference/ui.md#progress-fills), plus typed text entry, toggles, stepped sliders, single/multiple selections with revision-guarded fixed-tick edits and checkpoints. Explicit catalogs admit up to 16 locales, 512 keys per dictionary, four fallbacks and 256 KiB of text; reports identify selected and resolved locale. Literal named interpolation plus cardinal plural forms with pinned CLDR37 rules and explicit category/rule-locale reports; [authored fonts/shaping](../reference/text-shaping.md) adds opt-in bidi. Device input admits 32 ordered messages/64 KiB per tick. See [controls](../reference/ui-controls.md). |
| 2D lighting | Eight enabled point lights, 32 polygon occluders and 128 edges, one ambient environment, explicit receiver/shadow masks and painter-layer ranges. Opt-in sprite/tile receivers, composed planar transforms and hard shadows; material-program emission remains independent. Legacy sprites and particles retain unlit rendering. Optional fixed eight-tap soft shadows, linear tangent-space normal atlases and explicit physics-derived box/circle/capsule/polygon outlines; shared capacity admission and actual WebGPU/WebGL fixture checks. See [lighting](../reference/lighting2d.md). |
| Scheduling | Fixed 60 Hz, serial ordered systems with shared native/Wasm local-TRS play interpolation. Incarnation/ancestor/rig/skin/ownership compatibility snaps affected pose chains across lifecycle edits; global teleport/load resets remain barriers. Legacy access declarations are advisory; checked callbacks enforce typed access. No parallel system scheduler. Opt-in captured runtime jobs support bounded native fork/join steps with deterministic admission and serial Wasm fallback. |
| Failures | Returned system errors quarantine a runtime. Direct in-process callbacks do not roll writes back. Debugger workers contain returned errors, panics and deadline failures; only valid completed worker state is committed. The supervisor kills the direct worker, not arbitrary game-spawned descendants. |
| Physics | Box/sphere/capsule colliders, 4–64-point convex hulls, compounds of up to 16 convex parts, bounded static triangle meshes, mutual collision groups and filtered shape/ray/overlap queries; at most 2,048 bodies, 128 character controllers and 1,024 fixed/revolute/prismatic/spherical/rope impulse joints. Hinge/slider limits and motors use explicit body-local meter frames. Nested rigid-body authority and nonuniform/sheared physical parents are rejected. Sphere size uses the largest scale axis. Optional per-tick displacement mode accepts bounded planar travel and yaw, retaining requested/actual motion receipts with exact backend consistency. A separate root-motion bridge submits graph intent through the pre-turn visual frame; the capsule remains the sole movement authority. Optional peak-solver-impulse thresholds latch breakage with explicit repair and complete save state. Explicit quaternion frames support arbitrary-gravity capsules and foot probes. Virtual-mass pushing uses actual own-motion sweep contacts and a total force cap with saved receipts. World-Y navigation/root-motion/displacement/balance adapters reject nonidentity frames. No multibody articulations or guaranteed dense-crowd resolution. Thin wide-faced hulls rest and roll on two-sided triangle meshes without sinking (EN-2). See `crates/engine_physics/README.md` for bounds and sensor semantics. |
| 3D navigation | Up to 512 convex world-space regions, 1,024 shared-boundary portals, directed jump/drop links and 2,561 visited search states. Preparation accepts rectangular floors or up to 4,096 vertices/512 floor triangles, including explicit static GLB primitive selection. Capsule envelopes, slope and blockers remain explicit. Up to 128 physical followers retain routes, launch/airborne/landing phases and exact receipts. Up to 128 sampled AABB obstacles close whole regions; opt-in local velocity sampling exposes neighbor/corridor observations. Public preparation is read-only and returns original publication guards. Opt-in runtime AABB subtraction preserves corridors and reconstructs sampled geometry on restore. Explicit3D carrier bindings support dock/board/ride/leave with physical support/carry receipts; optional bounded world-Y yaw preserves swept rider anchors and requires aligned docks. [Indexed prepared searches](../reference/navigation.md#indexed-route-searches) reuse region adjacency and a bounded ordered frontier while preserving exact route reports and saved-source reconstruction. [Budgeted captured searches](../reference/navigation-budgeted.md) add shared operation quotas, admission/completion caps, saved fairness and cancellation. Alternative [shared destination fields](../reference/navigation-shared.md) reuse exact compatible goals with eight bounded fields, capped extraction, mesh ownership and saved provenance; reverse-distance/hop/UUID ties are explicit. Opt-in [bounded corridor shortcuts](../reference/navigation-smoothing.md) shorten walking geometry while retaining crossing gates, slope elevations, traversal anchors and exact saved paths. Opt-in [reserved passages](../reference/navigation-passages.md) connect FIFO scope-owned capacity to explicit entry/exit/waiting points, sampled physical occupancy, cancellation clearing and exact saved continuation (16 pools/128 requests, X/Z walking only). Optional [portal bindings](../reference/navigation-route-passages.md) connect accepted routes to passage admission through normal move/cancel controls, preserving logical goals/revisions across staging, deferred changes, receipt acknowledgement and exact saves. [Entity targets](../reference/navigation-targets.md) add explicit incarnation-owned walking follow commands, world offsets, stop/resume hysteresis, eight destination updates per tick, passage-safe coalescing and exact saved continuation; target replacement requires explicit reacquisition. No full volumetric bake, arbitrary-axis3D carrier attachment, continuous funnel optimization or deadlock-free crowd guarantee. See [navigation](../reference/navigation.md). |
| 2D physics | Dedicated enhanced-determinism Rapier2D plugin: up to 2,048 bodies with box/circle/vertical-capsule, strictly convex polygon (32 vertices) or explicit compound (16 convex parts) collision. XY meter coordinates, +Y up, Z-only rotation and positive planar uniform parents. Impulses, world-point impulses, velocities, sensors and mutual layer filters; rays, fixed-orientation convex sweeps and bounded overlaps share geometric filtering. Up to 1,024 fixed/revolute/prismatic/soft-spring/rope joints retain complete solver checkpoints and observable results. Dynamic bodies enable CCD. Upright swept capsules expose grounded/jump/slope/step/snap state. Separate [top-down motors](../reference/top-down2d.md) sweep up to 64 rotation-locked circles with held world XY velocity, skin separation, bounded slide iterations and completed requested/actual motion receipts; they apply no gravity or platformer support policy. Marked box platforms add translating support carry, opt-in solid rotation and earliest-contact relative continuous casts for fast-platform pushes; fixed maps add per-cell convex slopes and one-way horizontal runs with checkpointed first-cell identities. One-way landing/drop-through affects character movement only; dynamic bodies and public queries retain complete geometry. Optional impulse thresholds latch breakage and explicit repair. Rotating support bounds angular/tip speed and swept arc work; one-way tops stay upright. One earliest additional carrier contact is resolved per capsule/tick, not coupled crush simulation. No multibody articulations; tick-end sensors can miss fast crossings. See [2D physics](../reference/physics2d.md), [joints](../reference/joints2d.md) and [character platforms](../reference/platforms2d.md). |
| 2D navigation | Up to 16 explicit world-XY grids/16,384 total cells and 64 swept-circle followers. Weighted four-neighbor routes preserve exact endpoint links, use conservative square radius-plus-skin clearance, and cap paths at 512 cells/514 waypoints. Explicit request revisions, 0–16 automatic replans, actual motor receipts and scene-scoped ownership survive checkpoints and world admission. CLI/MCP/HTTP preparation retains original scene/catalog guards. Separate platformer graphs cover jumps/drops/carriers below; explicit sampled rectangle obstacles carve conservative grid cells, and opt-in local crowd steering uses prior-motion neighbors and solver receipts. No implicit collider bake or deadlock-free crowd guarantee. See [routing](../reference/navigation2d.md), [following](../reference/navigation2d-following.md) and [authoring](../guides/navigation2d-authoring.md). |
| 2D platformer navigation | Explicit graphs with 128 fixed box stations/256 walk, jump, drop or carrier links; 16 physical followers and graphs. Capsule clearance, link closures, deterministic costs, bounded timeouts, carrier docking/support phases and replay-validated saves. Physics owns every displacement. Guarded automatic preparation discovers fixed box stations and bounded jump/drop trajectories for a selected capsule; static obstructions are conservatively checked. Upright rectangular tile runs and convex polygon faces preserve actual first-cell/CCW-edge identities, slope-aware stations and capsule clearance; opt-in rotating2D carriers board/leave only at sampled level docks. Convex polygon tile routes use explicit authored faces and slope-aware capsule sweeps.3D rides use the separate3D navigation subsystem. See [platformer routes](../reference/platformer-navigation2d.md). |
| 2D content | Explicit rectangular sprite frames (256), clips (64), 1,024 total steps and 216,000 ticks/clip; 4,096 animated sprites. Integer clocks, source identity and flips are checkpointed; read-only previews allow 600 ticks. Named maps allow 4,096 cells/map, 16 maps/16,384 cells/scene, 256 tile definitions and 64 reusable stamps. Visual/collision projections must agree exactly; optional solid-tile overrides select normalized convex polygons (3–8 vertices) or character-only one-way tops. Legacy boolean tile grids remain valid. Tilesets are serializable inline values, with no implicit shared-asset updates. Optional terrain rules resolve complete 16-mask cardinal or 47-mask gated-diagonal tables from explicit connection groups. Source cells, tags and collision stay semantic; inspection explains every frame and guarded preparation reports all changed neighbors. Optional [animated tiles](../reference/animated-tiles.md) select frames after terrain using one source-bound integer clock per map: 64 clips, 1,024 total steps and 216,000 ticks/clip. Typed play/pause/restart/seek behavior commands and guarded 600-tick isolated previews preserve source/collision projections. [Chunked worlds](../reference/chunked-worlds.md) add bounded geometry/collision residency and semantic neighbor resolution across source chunks. Inline grids remain memory-resident; immutable external tile pages load on demand with a terrain halo, guarded admission and bounded saved residency. [Skeletal2D](../reference/skeletal2d.md) adds explicit weighted planar Sprite meshes driven by existing rig/graph/controller bone poses, guarded rest binding, deformed bounds/picking and interpolated palettes on both browser backends. Read-only [atlas packing](../reference/atlas-packing.md) adds deterministic single-page packing, extruded padding and pivot-preserving trimming with original-guard publication. Image-driven single-chain sprite rig preparation now generates bounded alpha-grid geometry and nearest-segment weights under original guards; no anatomical limb inference, proprietary skeletal import, rotated stamps or implicit connections between independent maps. See [sprites](../reference/sprites.md) and [tilesets](../reference/tilesets.md). |
| Animation | [Scene sequences](../reference/sequences.md) coordinate registered typed properties across entities with weighted tracks, sections and ordered cues. The legacy clip retains self-targeted translation/rotation/scale/color/roughness/metallic keyframes, looping, markers and playback controls. Rotation uses normalized shortest-arc interpolation. Named joint hierarchies and fixed-tick pose crossfades are implemented. Imported LINEAR/STEP/CUBICSPLINE channels bake at 60 Hz. Rigs allow 128 nodes, 4,096 keys/track and 131,072 total keys; the 8 MiB scene limit still applies. Bounded DAG pose graphs add 1D and explicit convex triangulated 2D blend spaces, exact-joint masked override and rest-relative additive layers, with observable leaf clocks/weights and pause/seek/restart. Optional graph root motion extracts translation, Y-axis yaw or opt-in full XYZ quaternion intent from one direct-child joint, integrates loop seams per leaf, removes the extracted visual motion and exposes checkpointed deltas for a game consumer. Turning requires a centered locomotion root; translation is converted into each leaf’s previous heading before blending. A read-only consumer helper proposes translation in the old owner frame followed by the local turn, with duplicate/stale consumption guards. An optional physics bridge resolves that intent through upright capsule collision and exposes requested/actual displacement, while the descendant visual rig follows the resolved body. Standalone graph playback emits no markers and remains exclusive with state-machine/legacy rig playback. A separate bounded unified controller selects embedded graphs, supports interruptible frozen-pose or opt-in bounded live-source crossfades, explicit integer phase synchronization and declared event-source leaves with typed admission conditions and optional marker-name deduplication. Selected transition, sampled parameters, condition results, fade progress and marker/loop/finish observations are checkpointed. Only the destination graph supplies root motion during visual fades; IK runs after the reconstructed base pose. Explicit local-rest retargeting prepares target-rig tracks from reviewed node maps and translation policies. Bounded two-bone IK modifies legacy and graph poses with checkpointed targets and exact reconstruction. Sampled world-space foot locks and ordered aim/copy-rotation/rest-relative XYZ-limit constraints integrate with reconstructed legacy/graph/controller poses. Bounded GLB morph targets and baked weight clips feed independent fixed-tick weight playback with frozen crossfades. [Advanced animation](../reference/advanced-animation.md) adds bounded planar motion warping, shared-tree multi-effector IK and explicit moving-surface foot anchors, with sampled-input replay and physics receipts. [Character environment interaction](../reference/character-environment.md) adds prior-physics ground probes, normal-aligned feet, local surface anchors and exclusive capped capsule balance against an explicit contact hull. Conservative [rig mapping](../reference/rig-mapping.md) proposes selected-skin correspondences; explicit local-rest retargeting remains a separate operation. Reviewed anatomical rest frames now align axes and optional local bone-length translation ratios; full XYZ extraction uses shortest rotation-vector blending and explicit capable consumers. No automatic anatomical inference, standalone/state-machine root-motion extraction or implicit morph/skeletal clock sharing. |
| Prefabs | Bounded nested sources, single-parent variants, typed named instance parameters, field provenance and stable flattened instance identities. Explicit tested dependency-aware rollouts retain parameters and overrides and reject untracked edits. Source updates and scene publication remain separate; dependencies stay pinned until explicitly repinned. No automatic propagation or scripted parameter expressions. Custom entity references must be declared. See [composition](../reference/prefab-composition.md) and [tested rollouts](../guides/prefab-changes.md). |
| UI/input | Up to 1,024 UI elements, 32 layout levels and 256 input maps. Text/panel/button with scalar resource binding; shared Rust row/column/overlay/grid layout, wrapped flow, measured intrinsic text/container sizes with explicit sizing-cycle rejection, UI-subtree prefab capture, shared modal focus scopes with lifetime-safe transient restoration, typed single-pointer drag/drop with fixed-tick revision-guarded events and shared transient identity/placement feedback, [anchored popups and delayed passive tooltips](../reference/ui-popups.md) with shared viewport placement and transient hover/focus state, [virtualized fixed-height lists/grids](../reference/ui-collections.md) with up to 4,096 stable item IDs, 128 visible cells, optional shared image/secondary-text/badge presentation, up to three per-row buttons with structural-source-safe live price updates and saved fixed-tick activation delivery, complete dormant asset admission, shared touch tap/swipe/hold arbitration with bounded inertia, and source-guarded item dragging to typed entity/item targets with before/onto/after placement, bounded constraints and clip/scroll diagnostics. Opt-in rich text uses bundled hash-bound Roboto metrics and literal styled spans, up to 128 spans/8192 UTF-8 bytes/256 lines per element. Player/Studio candidates preload matching FontFaces. Keyboard/gamepad focus and up to ten independent virtual hold/stick controls support simultaneous input. Existing keyboard/mouse/eight-gamepad/world-pointer maps remain available. Opt-in embedded hash-bound OpenType fonts use Rust shaping/bidi and browser SVG glyph paths. See [text shaping](../reference/text-shaping.md) for font/outline bounds. No system-font fallback, general gesture recognition or physical-mobile support claim. See [UI contracts](../reference/ui.md). |
| Camera obstruction | Optional source sphere sweeps resolve follow distance. The separate final composition bridge checks blended/impulse views and prior-eye movement, caps recovery, and saves requested/resolved views plus hit/overlap diagnostics. Protected presentation uses completed samples at every alpha. Sensors and explicit exclusions are skipped; unresolved placement conflicts remain explicit. No whole-frustum sweep, moving-obstacle continuous sweep or automatic depenetration. See [final obstruction](../reference/camera-obstruction.md). |
| Audio | One deterministic mixer with 16 buses, 128 named cues, 16 weighted variants/cue, 64 overlapping voices, priority/concurrency/cooldown receipts, private seeded variation, gain/mute/solo, fixed-tick fades and activity ducking. Up to 16 equal-duration music layers and 32 states preserve phase through quantized crossfades and complete saves. Shared agent/Studio guarded previews and isolated audition; all dormant assets export. Legacy source transports remain supported. PCM/float WAV and shared Rust FLAC decoding; bounded immutable stream manifests (512 complete segments, one hour), three-segment lookahead and eviction; 16 stream voices within the 64-voice device pool. Explicit persistent mixer roots retain compatible music graphs across world travel. Gesture unlock, 128 MiB decoded/reserved cache, 32 MiB per file and four concurrent loads. Quantized deterministic 0.5–2x cue pitch with fractional source phase, explicit listener, 64 masked acoustic boxes and opt-in filtered 2D/3D physics occlusion rays, per-voice high/low-pass and compressor (three nodes). Stream schedules honor pitch. Bounded finite cue convolution provides seeded stereo reverb with predelay, damping and controlled tails. Shared MP3/AAC-LC ADTS/Ogg Opus decoding, immutable <=2s impulse responses, sixteen explicit rectangular acoustic rooms with six first reflections/Sabine tails, and independent speed for <=5s effect clips are implemented. No MP4/M4A, multichannel codecs, portal propagation or streaming/music time stretching. Authored clocks drive simulation; device output is not sample-identical across platforms. See [audio](../reference/audio.md). |
| Saves | Exact full checkpoints retain their compatible-simulation/catalog/content rules and 8 MiB limit. Separate 1 MiB durable progress envelopes use stable game IDs, up to 32 explicit schema versions, validated adjacent migrations and typed pre-startup resources. CLI/MCP/HTTP expose guarded inspection, preparation, capture and isolated verification. Studio/player progress slots use exact-byte revisions and compare-and-swap in IndexedDB or native desktop storage. Loading starts current authored content at its entry, with game-owned checkpoint selection, and leaves the original save untouched. Guarded cloud progress synchronization adds authenticated account/game slots, explicit two-sided review and durable retries. No arbitrary checkpoint migration or automatic repair of missing game content. Checksums detect corruption, not authenticity. See [progress saves](../architecture/progress-saves.md). |
| Host channels | Opt-in: `EngineBuilder::register_host_channel` reserves up to four `engine.<name>@N` nil-entity channels on `InputState.messages`. With none registered the catalog, checkpoints and lane are unchanged; with one, admission rejects unregistered pattern channels, non-nil entities and more than 16 messages per step, and each step call (paused ones included) removes the messages before scope expiry and hands them to a trusted handler, so systems never see them. The capture reset passes through untouched. `engine_platform` registers `engine.platform@1`. See [input contexts](../reference/input-contexts.md#host-channels). |
| Platform services simulation crate | `crates/engine_platform` (PS-2a foundation, PS-2b non-monetization services, PS-3 monetization and durable section) installs the session resource `engine.platform@1`, the scene companion `engine.platform_owners@1`, the host channel, two catalog extensions and a world validator for a game's `PlatformManifest`: the complete version-1 wire with bounded fault-free admission (every malformed, oversize or stale message is a receipt), the request table with per-group concurrency, owner expiry and world-travel abandonment, effect log, revisioned desired state, receipts ring, the wall clock as recorded facts (`now`, `elapsed_since`, time away, trusted high-water mark, `local_day`) and the game-facing `api`. The non-monetization services of `services/` are implemented: per-key remote-config validation with staged activation, typed reads with manifest defaults and experiment variants, the emit-time analytics schema check, the rate-limited `engine_platform_receipt` event, notification-plan and user-property rules. The monetization semantics (PS-3) are implemented: the contiguous-prefix grant ledger for `ads.reward` and `purchases.transaction` (strict per-instance order, capacity checks before any outcome advances the mark, `admission_serial`, instance-mark LRU), the idempotent `purchases.finished`, `purchases.revoked` and `journal.floor`, the held inbox with the `InboxFull` request refusal, provisional entitlements merged by `basis_serial`, the ads and purchases request checks, and the durable section `engine.platform@1` version 1 (no tick or boundary values, at most 256 KiB, rebuilt by `seed`) with `durable_view` and the `platform_progress_contract_required` build check. The host driver and web provider are described below. Real ad, purchase and notification delivery require native SDK providers. Proven by `cargo test -p engine_platform` (including the 17 crash-window tests), the 25 microsecond validator budget and native/Wasm admission parity of the per-step state and the durable section bytes (`verify_admission.mjs`). See [platform services](../architecture/platform-services.md). |
| Platform services host driver | `crates/engine_platform_host` (PS-4a) is the one Rust implementation of the exactly-once host rules. `PlatformHost` reads the world only through `PlatformView`, queues facts and journaled grants and composes them into the input lane in the D9 order (at most 8 messages and 16 KiB of platform payload, every append checked with `InputState::validate`), with the attach order, the two-phase journal J1-J12 (versioned `engine.platform.journal@1`, injection only after a persisted version, commit only from `committed`, compaction below every retained slot, soft and hard backlog bounds, floors, live-ops values readable by `peek_live_ops` before any SDK), `pump` (poll and journal with no step), `step_failed`, `neutral_step_due` and the driver timing (watchdog, missing dismiss, reward hold, finish retry, store and consent refreshes, ad-load schedule). It speaks `engine.platform.port@1` (`port::validate` bounds every inbound kind), maps bindings (`platform.toml` model with validation against the manifest, unit and product resolution, Firebase reserved names) and derives consent facets and Firebase consent types from UMP, TCF, GPP and ATT values (`consent::derive`). A host-only edit keeps `identities.simulation` (a separate build-identity domain). The deterministic device stand-in (PS-4b, `mock`) is a seeded `MockPolicy` (the contract's JSON), a `MockProvider` that emits only port events (each one re-read through `port::validate`) with a `MockStore` that outlives a process, a `MockHost` (the real driver in `Mock` mode with in-memory journal, four progress slots and an exact slot), `mock::drive` for in-process runs (`DriveReport.injected` is what PS-5 merges into a resolved tape) and `DeviceLife`, which adds process kills at every journal window, rollbacks, app updates, store redeliveries and save cadence and checks I3, I5 and I6 as it runs. `tests/exactly_once.rs` runs seeded schedules (`ENGINE_PLATFORM_CASES`, default 1,000) and `tests/crash_windows.rs` holds the 17 contract windows against the real driver. The web ship shell uses this driver for first-party consent and analytics. Scenarios (PS-5), desktop and mobile transports, and native SDK modules remain planned. Proven by `cargo test -p engine_platform_host`, the wasm32 build and `cargo test -p engine_cli --test platform_identity`. See [platform services](../architecture/platform-services.md). |
| Engine durable sections | Up to four engine-owned sections (each and all together at most 256 KiB) persist in an `engine-progress-save` version 2 envelope beside the game's data, with an optional `ProgressSummary` hook (a `BigNum` key and a 64-byte caption). `EngineBuilder::register_durable_section` validates the name, version, bounds, migration chain and the `engine.*` resource it seeds; capture reads sections and game data from the same world and fails `progress_section_oversize` above a section's bound; preparation validates, migrates twice and seeds each section into its own resource only. A build with no section or summary hook writes byte-identical version 1 saves and keeps its catalog hash. Browser slots, the native desktop store, cloud progress and `engine progress` accept version 2. No game registers a section yet; the platform section lands with PS-3. See [progress saves](../architecture/progress-saves.md#engine-durable-sections-and-envelope-version-2). |
| Determinism | Same-build replay and concrete native/Wasm workloads are checked. No universal guarantee across arbitrary plugins, architectures or future compiler/engine versions. |
| Numeric transport | Roundtrip float parsing and semantic hashes preserve accepted values. Signed zero is normalized. Numeric magnitudes beyond JavaScript's safe range require string/binary serde adapters. |
| Big numbers | `crates/engine_numeric` (leaf crate: `serde` and the pinned `libm`) implements the [big-number design](../reference/big-numbers.md): non-negative `BigNum` with an 18-digit decimal significand and `i64` exponent, half-even arithmetic, canonical string serde and libm-only transcendentals, proved by `scripts/bignum-oracle.py` (26,009 vectors in `test-assets/bignum/vectors.json`, including `from_f64` ties and `pow_f64` regions; `--stress` writes 500,000 more) and `node crates/engine_numeric/examples/verify_bignum.mjs` (native/Wasm bit-exact, bench targets). `pow_f64` is held to 1.5 times the other transcendentals' `1e-15` bound. `engine_core::numeric` re-exports the type, `EngineBuilder::enable_big_numbers` adds the catalog's `numeric_types` entry (absent otherwise, so other catalogs keep their hash), UI bindings accept `{value:big}`, `{value:big.N}`, `{value:sci.N}`, `{value:eng.N}` and `{value:letters.N}`, scenario assertions accept `"numeric":"big"`, and discovery lists kind `numeric_type`. Locale formatting and a signed variant are open questions. |
| Scene model | 4,096 entities (shared by standalone `engine.sprite@1` entities; the renderer's 65,536-quad sprite/tile budget is reached via `engine.tilemap@1` cells), 64 components/entity, 8 MiB input. Unknown built-in fields, invalid ranges and hierarchy cycles fail. Custom unknown-field policies follow registered serde/validators. |
| Persistence | Cooperative advisory project/scene locks and same-directory replacements. Groups allow 64 guarded scenes, an 8 MiB normalized request, 64 MiB combined archived before/after bytes and a 128 KiB receipt. Uncontrolled filesystem readers may see partial publication; external third values stop recovery. Network filesystems, Windows durability and physical power-loss behavior remain unverified. |
| Service | Loopback, Host/Origin checks, bounded requests and confined project paths. Trusted local workspace with a bounded HTTP worker pool; cooperating authored operations serialize under project locks. Builds execute trusted Cargo code. |
| Assets | Content-addressed GLB/PNG/JPEG/WAV/FLAC/MP3/AAC-LC/Ogg Opus/material-program storage and integrity checks. Typed plugin declarations expose authored component references through one bounded resolver for validation, inspection, reimport and export; resource defaults/runtime choices are outside scope. Tracked source recipes add reviewed reimport and three-way generated/authored merges; dependencies and recipe/scene publication are guarded together. Project imports capped at 32 MiB. Shared character inspection/preparation validates nodes, skins, accessor ranges, images and clips; renderer/host performs remaining device admission. The shared parser’s 64 MiB GLB limit does not raise the 32 MiB project import limit. |
| Skinning | Four influences/vertex, 64 joints/skin, 512 active skin bindings and 2,000,000 deformed vertices per frame. Singular or near-singular blends are rejected rather than rendered with invalid normals. Reviewed [rig mapping](../reference/rig-mapping.md) proposals feed explicit local-rest retargeting. Explicit reviewed axis/length calibration is supported; no automatic anatomical inference or animation-wide bounds. |
| Materials/lights | UV0/UV1 color, normal, metallic/roughness, emissive and occlusion PNG/JPEG maps with independent samplers/transforms and correct color/data roles. Opaque/masked/blended alpha, double-sided surfaces and GLB `KHR_texture_transform`. Sixteen point/spot/rectangular lights; optional local shadow atlas has twelve faces (point=6, spot=1, rect=4), alongside directional shadows. Explicit camera-distance `engine.lod@1` windows select color/shadow/picking geometry; opaque compatible instances batch automatically. Blended primitives use default far-to-near sorting or opt-in weighted composition and do not cast shadows; picking remains geometric. Static [mesh detail](../reference/mesh-lod.md) adds bounded automatic edge-collapse preparation, immutable streamed levels and complementary distance dithering. Four-sample rectangular area lighting and opt-in weighted mesh/effect transparency are available; see [area/transparency](../reference/area-transparency.md) for approximation, float-blend and triangle limits. See [renderer capability limits](../architecture/render-capabilities.md). |
| Renderer extensibility | Named fixed-resolution secondary views (four, 4,194,304 combined pixels), explicit ordered composition, capability-aware linear HDR accumulation, final tone mapping, bloom, color adjustment and FXAA. Up to four ordered post-domain programs read preceding linear color and original normalized opaque depth using two reusable targets per view, before tone/UI; no temporal history or writable inputs. See [screen effects](../reference/screen-effects.md). Immutable portable WGSL surface programs support typed parameters and declared textures on 3D and 2D geometry; source-located compiler diagnostics, guarded authoring preparation and isolated preview descriptors share Project operations. GPU candidates retain prior working state on rejection. Bounded optional vertex hooks support static mesh/primitive displacement with enforced radius and original-geometry picking; skeletal/morph, terrain and 2D combinations reject. Named secondary outputs can supply mesh/primitive base-color textures; consumers are excluded from source views. No recursive render-texture sampling or unrestricted shader resources. See [contracts and verification](../architecture/renderer-extensibility.md). |
| Render targets and device loss | Render targets are keyed only by allocation fields (surface and primary size, resolved HDR, the scene accumulation format, transparency mode, outline-target and outline-normal-target presence, shadow map size (the authored `environment.shadow.map_size`, else 2048), each view's id and size; the shadow maps themselves are created by the first frame that needs them and reported in `capabilities_json().shadows`); the accumulation format is resolved from HDR, the `pixel` block and `post.tone_mapping` (`Rgba16Float` when HDR resolves on, `Rgba8UnormSrgb` in pixel mode with HDR off and `tone_mapping: none`, otherwise `Rgba8Unorm`), so changing `tone_mapping` allocates only when it changes that format. Cameras, rectangles, opacity, order, exposure, tint, bloom, FXAA and the LUT settings are read from the active configuration every frame, so editing them allocates nothing, and configurations with equal keys share one allocation. Tone, bloom, FXAA and composition keep persistent uniform buffers written with `queue.write_buffer` and bind groups rebuilt only with their targets. `capabilities_json().render_targets` counts `target_allocations`, `allocation_bytes` and `pipeline_prepares` (0 until lazily created pipelines exist; `prewarm()` compiles the 17 pipelines of the `Rgba8UnormSrgb` accumulation (the 14 scene pipelines and the three outline draws: flat, strength, crease) once, whether or not the active configuration uses it, and returns how many it compiled, 0 on later calls). A lost device or surface sets `RenderStatus::Lost { reason }` (`status()`, `render_status_json()`); drawing then returns the former error and draws nothing, and the host replaces the renderer. GPU validation errors stay sticky faults with status `Ready`. Without the `pixel` block, composition uses a full-surface target; the optional independent `resolution` policy controls the primary target; see the pixel mode row below. |
| Pixel mode | `render_pipeline.pixel` (`engine_model/src/pixel_mode.rs`: `pixel_world_size`, `min_internal`, `max_internal`, `fallback`, `backdrop`, `overscan`, and the `snap_camera`, `subpixel_compensation` and `outlines` fields that later packages read) is validated at authoring and admission, requires `post.fxaa: false`, and never changes a document that omits it. `renderer_pixel.rs` fits the surface (`k`, internal size, origin, `fit: integer \| clamped \| below_minimum`); the primary view renders at the internal size plus `overscan` per edge (an orthographic camera spans `(w + 2m) × (h + 2m)` internal pixels of `pixel_world_size`), pixel views (`pixel_rect`) blend into the internal image, and compose writes the surface directly: nearest ×k with `backdrop` bars, or sharp-bilinear below the minimum and for `fallback: sharp_bilinear` on a clamped fit. `rect` views then draw over the surface as before, mixing translucent views in linear light on every backend (a surface that is not sRGB, such as a WebGPU canvas, is configured with its sRGB view format and the blend draws through that view). No full-surface composition target is allocated (about 2.9 MB of view targets at 1080×1920, under 8 MiB at 1179×2556). `capabilities_json().pixel` reports the fit receipt; `outlines` reports `{ enabled, prepass, kernel, crease }` (`prepass` is `mrt` while an outlined owner exists, `crease` is true while the normal target is allocated). With `pixel.outlines.enabled` the outline pass takes `depth_threshold`, `depth_slope` and `kernel` for the silhouette test (metres of view depth, `cross` or `square`) and `normal_threshold` for the crease pass (`engine.material@1.outline.crease`, additive on convex interior edges, with a third prepass target for the octahedral normal); `outline.strength` multiplies the linear scene colour instead of painting a flat colour. Scenes without `pixel.outlines`, `strength` or `crease` render and allocate as before. `capture_outline_prepass` (native, `#[doc(hidden)]`) reads the prepass back with a CPU reference of both edge tests. See [material outlines](../reference/material-outlines.md#strength-crease-and-pixel-parameters). With `snap_camera` an orthographic primary camera snaps in f64 (`renderer_camera_snap.rs` `resolve_pixel`: `t' = t + (round(a)−a)·s·R + (round(b)−b)·s·U` on the lattice of `pixel_world_size`, residual `r` in [−0.5, 0.5]; only the final matrices narrow to f32), so a pan moves the internal grid by whole texels; with `subpixel_compensation` compose carries `r` through `ComposeSettings.crop` and samples texel `floor((p + 0.5 − origin)/k + m + (r.x, −r.y))`, which moves the picture by `round(k·δ)` surface pixels, and without it by whole internal pixels. Perspective cameras are not snapped. The receipt reports `snap: snapped \| off \| unsupported_perspective` (`off` whenever `snap_camera` is false, whatever the projection, as in the `resolution` path) and `residual`. Picking follows the pixel fit: `primary_resolution`, `primary_coordinate`, `effective_camera` and `primary_compensation` answer from `renderer_pixel.rs`, so `pick`, `pointer_ray`, `ground_point`, `project_world_points`, `entity_bounds_json` and the gizmo hit test hit what is displayed and a tap in a letterbox bar hits nothing; `viewport_mapping_json()` keeps its resolution fields and adds `pixel` (`k`, `internal`, `overscan`, `origin`, `residual`, `fit`, `scale`, `snap`). `capture_internal_rgba` (native, `#[doc(hidden)]`) reads the internal display image. Native offscreen capture is limited to 2048 per side, so the 1179×2556 and 1320×2868 fit rows are unit-tested, not captured. Stability: `engine.pixel_snap@1` (optional `group`, a retained entity reference) snaps the entity's or group root's world translation to the primary camera's lattice for drawing and picking only, `engine.dither_fade@1` drives the Bayer lane in the shadow, depth and lit passes (rejected beside `engine.mesh_lod@1`), and `environment.shadow` fixes the directional light box (`bounds`, `map_size` 512, 1024 or 2048, `snap`); receipts are `capabilities_json().stability` and `.shadows`. Evidence: `engine_model` bound tests, `renderer_pixel.rs` fit-table and byte-count tests, `renderer_camera_snap.rs` reconstruction and snap-state tests, the example helper tests, and `scripts/check-pixel-presentation.py` (Metal) and `scripts/check-pixel-presentation-browser.mjs` (WebGPU and WebGL2) over `test-assets/pixel-art/`, including the `snap/` cases (`pan_sweep`, `pick_residuals`, `bars_pick`, `perspective`, `state_unchanged`) the `outline/` cases (`silhouette_strength`, `crease`, `instances`, `off`) against the CPU edge reference and the `stability/` cases (`cart_whole_texels`, `shadows_follow_image`, `dither_coverage`, `lazy_shadows`). |
| Tone `none` and LUTs | `render_pipeline.post.tone_mapping` (`aces`, the default, or `none`) and `post.lut` (`engine_model/src/render_lut.rs`: `texture`, `size` 16 or 32, `filter` `nearest` or `linear`, `blend_to`, `blend` 0..1, `blend_mode` `dither` or `mix`) are validated at authoring; documents that omit them are unchanged. `none` is `clamp(color · exposure · tint)` with saturation and contrast in the usual order. With `hdr: off` in pixel mode and `tone_mapping: none` the scene accumulates in `Rgba8UnormSrgb` (encoded storage, linear blending), so 48 unlit sRGB colours are byte-exact on Metal, WebGPU and WebGL2; with `hdr: auto` the RGBA16F scene is exact after encoding; without the pixel block, or with `aces`, the 8-bit linear `Rgba8Unorm` target is kept and loses the dark colours (the palette cases' counterfactual). The sRGB scene's pipelines, including the material-outline dilation pipeline (so `engine.material@1.outline` silhouettes draw in the sRGB scene and are byte-exact palette colours), compile on first use or in `prewarm()` and count in `pipeline_prepares`; authored material programs, GPU particles and weighted transparency are refused with that scene format. A LUT is an `N² × N` strip applied to each view's display image after tone mapping and before pixel views and composition (texel `x = b·N + r`, `y = g`; `linear` is trilinear; `dither` takes the second strip by a 4×4 Bayer threshold on internal-image coordinates with the blend quantized to 1/16, `mix` interpolates). Both strips are declared `texture` references, loaded as ordinary textures, and checked to be exactly `size² × size` pixels at admission. `capabilities_json().tone` reports `tone_mapping`, `accumulation`, `palette_exact` and the `lut` summary. Evidence: `engine_model` bound and reference tests, `renderer_lut.rs` reference tests, `render_status` admission tests, `test-assets/pixel-art/palette/` and the `palette/` cases of the pixel presentation checks. |
| Diagnostic geometry and native capture | Explicit persistent [debug lines/circles](../reference/debug-draw.md), world/local coordinates, optional opaque-depth testing and a complete-scene 4,096-segment limit. [Native offscreen scripts](../guides/native-offscreen.md) compose scene views and shared native UI without a window/surface, produce bounded RGBA/PNG readbacks at fixed ticks and preserve complete simulation state. Pending travel/unloaded pages are rejected; no mobile-device or cross-GPU pixel claim. |
| Export | Selected scene or all declared world members including dormant additive layers, referenced mesh/texture/audio/material-program assets and their explicit texture dependencies, compiled runtime and hash manifest; fresh output only, 256 MiB payload cap. Dedicated player allowlist excludes Studio and project APIs. Optional UTF-8 `CREDITS.md` is bounded to 64 KiB and included in payload hashes; arbitrary project documents are not copied. No automatic hosting/compression configuration. |
| Performance/platforms | Explicit resource bounds and reproducible measurement scripts; no physical-mobile loading/frame-time SLO. Full snapshots retain physics bytes and authored animation. A separate typed device projection sends only input/UI/audio components, presentation and events to the browser host; complete agent observations remain available. Broader mobile, Safari/Firefox, accessibility and GPU-loss testing remain open. |

## Verification

The [runtime composition fixture](composition-scaling.md) combines 8/32/64
runtime-spawned actors, physical navigation, sprite animation, owned timers and
deferred destruction, with complete native/Wasm state and saved continuation.
Its separate release benchmark distinguishes lifecycle spikes, ordinary tick
cost, allocation requests and profiler attribution. The
[validator diagnostic](composition-scaling.md#immutable-validation-attribution)
separates scene encoding, model validation, live world validation and the actual
registered invariant callbacks. The [empty-tween optimization](composition-scaling.md#complete-world-invariant-checks--2026-10-26)
avoids an unused scene allocation while retaining custom codec/wire failures and
full active-tween checks. This evidence does not establish GPU
performance, dense-crowd behavior or a general parallel-system scheduler.

Run the checks in [README](../../README.md). They cover registration/scheduling, numeric transport, physics replay, parented bodies, save corruption/compatibility, prefab expansion/reference remapping/overrides/rebase/recovery, animation/audio/UI/input contracts, transaction journals, HTTP/MCP operations, asset paths and export integrity.

Renderer tests validate shader entry points and GLSL ES translation, actual imported transforms/materials/UVs/images/samplers, bounds/picking, malformed assets, allocation limits and linear-light mipmaps. Native tests do not establish real GPU/browser behavior. The targeted skinning browser fixture has exercised independent actor palettes, deformation-specific shadows and picking on WebGPU and WebGL2; this does not replace full-game acceptance.

`check-editor-recovery.mjs` exercises real editor transaction functions with faulted mock transports. `check-game-host.mjs` exercises the actual host module with mocked DOM/audio devices, including keyboard unlock, input isolation, pitched camera audio, WAV allocation checks, retry bounds and transport generations. `check-character-authoring.mjs` verifies one guarded commit, scene/context changes during preparation, precommit rejection and uncertain-receipt recovery. `check-player.mjs` covers save/load lifecycle and candidate failure retention using actual player functions with controlled storage/runtime/render boundaries. Real Web Audio, IndexedDB durability and rendering require browser acceptance.

Project acceptance is separate from the legacy arena/physics/MotionPlugin conformance scripts: a fresh project must compile its custom registry into both applications, expose it through agent operations, produce matching simulation evidence, retain a working build after deliberate compile failure, recover, and export a runnable package. See `scripts/check-project-workflow.py` and the independent workshop game's tests.

The [IK and retargeting acceptance](../evidence/ik-retargeting-acceptance.json) records 449 passing
workspace tests, exact native/Wasm transfer and pose reconstruction, four lab replays,
96 browser checks across WebGPU/WebGL2 and a verified standalone export. Earlier
worker timeouts, harness corrections and one unresolved aborted sprite request from
a prior browser run remain recorded alongside the clean final run.

The [directional locomotion acceptance](../evidence/directional-locomotion-acceptance.json)
records 471 passing workspace tests, explicit 2D blend spaces, Y-axis root turns,
five native/Wasm scenario endpoints, exact restored continuation, 124 checks across
ten WebGPU/WebGL2 contexts and a standalone locomotion-scene export. Geometry,
turning-frame and consumption limits remain explicit in the linked contracts.

## Remaining roadmap

1. Tighten measured loading/frame/build budgets with named-device evidence, then expand physical mobile, Safari/Firefox and GPU-loss coverage.
2. Expand the prespecified agent evaluation beyond the successful Relay Collector creation pilot to both reference genres, diagnosis and repair tasks, repeated trials and a matched baseline. One pilot does not establish a completion-rate or cost advantage. See `docs/history/agent-evaluation.md`.
3. Expand the bounded animation/character capabilities through measured physical contact/balance needs and migration/versioning with executable compatibility contracts. Shared-body IK, explicit surface anchors and planar motion warping now have engine fixtures; automatic ground probes, foot-normal alignment and bounded capsule balance now have a separate physics adapter; separate contact-gated dynamic ragdoll balance assistance is available; anatomical muscle control and automatic gait inference remain outside the contract. [Character cohort results](../evidence/character-cohort-results.json) preserve technical outcomes, transcript contamination, the retained browser failure and unverified human artistic review; a clean isolated repeat remains necessary before claiming protocol success.
4. Extend tracing and debugger retention/session ownership where measured development tasks need them; complete accessibility and public-preview gates.

## Streamed 2D geometry

[Chunked worlds](../reference/chunked-worlds.md) provide bounded geometry/collision residency, signed chunk coordinates, cross-chunk terrain, a shared animation clock, saved deterministic selection and guarded source preparation. Inline sources remain in memory; immutable external tile pages support on-demand host loading, bounded terrain-halo caches, atomic admission and exact save continuation. Browser hosts pause at page boundaries until admission; there is no automatic geometric unloaded-boundary barrier.

### 3D terrain

Bounded shared heightfield source/render/fixed Rapier collision is implemented, with four numeric PBR layers, explicit sample weights, and three boundary-preserving distance tiers. Collision remains full resolution; rendering/shadows/picking share the selected tier. Native/Wasm full-save continuation and real WebGPU/WebGL checks pass for the recorded terrain fixtures. See [terrain contract and limits](../reference/terrain3d.md). The expansion adds four optional XZ/triplanar color textures, continuous geometric tier morphs, atomic raise/flatten/cut/fill brushes, and immutable height-page streaming with saved edits and bounded residency. Cut cells remain at full detail; no caves, fracture debris or layer normal maps. The expansion fixture passes on WebGPU and WebGL, including texture pixels, geometric cut picking and guarded page/save admission. Exact native/Wasm deformation and page continuation also pass; network authority now admits active and prepared-world pages against original state/epoch guards before stepping or peer readiness.

### Image lighting

Image-derived diffuse SH and bounded GGX reflection sampling, static spherical probes selected at geometry-owner origins, and explicit baked irradiance UV0/UV1 maps are implemented. Typed dormant dependencies ship in exports. Native/Wasm component/save parity and real WebGPU/WebGL counterfactual fixtures pass for the recorded builds. See [image-lighting contract](../reference/environment-lighting.md) for LDR image, static selection, sampling and baking limits.

### Authoritative multiplayer

Bounded eight-peer sessions now provide registered action admission, ownership transfer epochs, connection generations, complete checkpoint replication and client prediction/reconciliation. Native loopback HTTP (`engine network-serve`), the browser `NetworkHost` adapter, persistent length-prefixed JSON over `TCP_NODELAY` (`engine_runtime::network::transport::{NativeNetworkHost, NativeNetworkClient}`, supporting loopback/LAN `SocketAddr` binding via `--native-bind` and live desktop window co-op via `engine_desktop` `NativeCoopSession` / `PlayerRuntime::Coop` / `engine play --native --coop-join`, with F3 co-op HUD telemetry, connected-session offline-save rejection, and clean disconnect on window close), and a pure-`std::net` room-code TCP relay (`engine_runtime::network::relay::{CoopRelayServer, RelayNetworkHost}`, `NativeNetworkClient::connect_via_relay`, bounded `4..=16`-char `[A-Z0-9-]` room codes, `2 MiB` wire bound, host-disconnect room cleanup) share the same authoritative protocol. See [bounds and verification](../architecture/multiplayer.md). Single-scene authority has exact acknowledged frame deltas (`PollUpdate`) and bounded delayed remote-pose presentation. Private-view replication adds explicit public/owner field selection, per-peer resource projection, host-selected radius/group interest (up to 512 replicated scene entities per view; dense 4,000–65,000 horde sprites should use compact game-owned `engine.sprite_batches@1` resources) and authenticated asset allowlists. Stock SDK view clients render without receiving the server scene or checkpoints; this mode currently uses latest authoritative poses without prediction, audio/particles or automatic UI bindings. Authenticated same-host HTTPS proxy ingress and bounded historical box/sphere hit queries are available. WAN hosting still requires an external TLS proxy or encrypted tunnel/VPS; built-in TLS termination, NAT hole-punching, accounts, matchmaking, and WebSocket transport remain unsupported. Private-view WorldSession travel preserves the continuous clock and peer connections, uses guarded prepared projections and an all-connected-peer admission barrier, and supports complete campaign saves. Full-checkpoint prediction across worlds remains unsupported.

### Finite audio reverb

Cue DSP now supports bounded seeded stereo convolution with predelay, decay, damping and wet mix. Natural endings drain finite tails; pause/reset cuts them. Exact native/Wasm intent/save evidence and real OfflineAudioContext output are separate checks; see [audio](../reference/audio.md#finite-cue-reverb). Imported impulses and explicit rectangular room approximations are available; no arbitrary mesh inference or saved device memory.

### Automatic atlas packing

Read-only sprite packing produces a deterministic single-page PNG, extruded padding, optional pivot-preserving trim, named frame metadata and original-guard apply operations. Import the immutable result then publish through ordinary apply. See [contract and limits](../reference/atlas-packing.md); no implicit multipage, rotation, source resizing or recipe repin.

### Automatic rig mapping

Selected-skin proposals now normalize names, preserve side aliases and use unique generic topology, with complete ambiguous/unmatched diagnostics. Results flow into reviewed explicit retarget preparation and guarded publication. See [rig mapping](../reference/rig-mapping.md); reviewed anatomical calibration is a separate explicit step; no anatomical guarantee, automatic axes/scale inference, hidden recipe or automatic scene write.

Rectangular area emitters and opt-in weighted mesh/effect transparency are available with explicit sampling, adapter and per-view limits; see [area/transparency](../reference/area-transparency.md).

[Cloud progress](../architecture/cloud-progress.md) now includes an authenticated loopback service behind a same-origin HTTPS proxy, guarded local/remote comparison and transfer, tombstones and durable retry receipts. Token issuance/deployment remain host responsibilities; no automatic data merge or checkpoint sync.

The [October 15 capability acceptance record](engine-expansion-acceptance.md) connects the expanded features to their recorded proofs and remaining bounds.

The [UI visual layer](../reference/ui-visuals.md) adds typed image dependencies, shared
nine-slice geometry, encoded-sRGB image tint/alpha, padded text-block vertical
alignment, explicit named themes and device-selected state paints.
Native desktop now paints authored-font glyphs and supports the five typed
widgets through revision-guarded edits. Clipboard/accessibility integration and
full platform text-editor behavior remain outside this bounded adapter.
[Complete-scene effects previews](../reference/effects-preview.md) compose built-in effects
with physics and sequences while rejecting game callbacks/custom components.
The combined fixture provides exact native/Wasm continuation and repeatable
browser measurements with optional explicit performance budgets.

Gameplay build identity is now bound in the small game factory, so a gameplay
edit does not invalidate shared runtime/CLI/Wasm crates just to change an embedded
identity. Publication probes the compiled native factory and rejects missing or
incorrect simulation/authoring bindings while retaining the last good bundle.
See [factory migration](../architecture/build-identities.md#bind-identities-in-the-application-factory)
and [edit-loop measurements](performance.md#gameplay-code-edit-loop--2026-10-19).

### Web ship shell

`engine export --target web --shell ship` writes the shipping player: no development
navigation, playtest or progress panels, `viewport-fit=cover` with safe-area insets on
the DOM UI, first-gesture audio unlock and resume, a back hook, a splash until the
first submitted frame, a fatal screen and a canvas backing store at full device
resolution (the dev player keeps its `devicePixelRatio` cap of 2). The dev player and
its manifests are unchanged. Host tests, the export payload tests, Prettier and the
browser acceptance (`scripts/check-ship-shell.mjs`: Chromium WebGL2 and WebGPU at
390x844 and 412x915 with emulated safe areas, WebKit WebGL at 390x844, and the fatal
and modal back cases) pass. The backing store is device pixels on every browser run:
1170x2532 at DPR 3 and 1082x2402 at 2.625, checked against css size times
`devicePixelRatio` rather than the observer the shell reads. Chromium reports
`devicePixelContentBoxSize` and the shell uses it; Chromium is launched per ratio with
`--force-device-scale-factor`, because its CDP device-scale emulation alone reports the
box at css size (EI-095). WebKit has no box and takes `round(css x devicePixelRatio)`.
Physical phones are not measured. Saves and
restore (WEB-2), platform facts (WEB-6), the pacer's `requestAnimationFrame` policy
(PX-16), GPU-loss recovery (WEB-3) and the Capacitor wrapper (WEB-4) are separate. See
[web shipping](../guides/web-shipping.md).

### Web persistence

The ship shell keeps a player's game across reloads, tab closes and builds. At boot it
restores the exact `resume` slot when it belongs to the build and is not older than the
newest progress, otherwise the newest valid entry of a three-slot progress ring through
`prepare_progress` and `progress_candidate`, otherwise a fresh game. A failing record
moves to one of two quarantine slots with its bytes unaltered; a failure with both taken
shows the recovery screen (Retry, Export, Start new) and leaves every slot as it was. An
exact slot of another build is superseded, not quarantined, and a copy per build is kept.
Autosave writes the exact slot every 10 s of active play and progress every 60 s, plus
both when the page is hidden or leaves, and before the fatal screen reloads. Saves are
serialized between ticks and only read the simulation. `SaveSlots` requests
`durability: 'strict'` for every readwrite transaction and resolves a write at
`oncomplete`; `progressCommitted` fires after a progress write completed, for PS-8. The
dev player is unchanged. The host test covers the branches on a fake IndexedDB;
`scripts/check-ship-persistence.mjs` drives them in Chromium and WebKit on the action
game before and after its progress migration (reload restores the exact checkpoint hash,
the first autosave lands within 10 s of active time with a write latency of about 125 ms,
a hidden tab saves, corrupt records are quarantined byte for byte, the third failure shows
the recovery screen and changes nothing, Start new keeps every record, a build swap
restores through the migration, and a recorded input sequence reaches the same state
hashes with autosave on and off). Both browsers report durability `strict` for every
readwrite transaction. Durability on a real device, a Capacitor WebView (WEB-4) and two
tabs on one origin are not established. See [web shipping](../guides/web-shipping.md#persistence).

## Presentation primitives: viewports, masks and live fades

[UI viewports](../reference/render-textures.md#interactive-ui-viewports) reuse up to four named
camera outputs directly on the GPU, with explicit view-local picking and shared
layout-to-texture coordinates. [Geometric masks](../reference/ui-visuals.md#shared-geometric-masks)
add inherited ellipse, rounded-rectangle and convex-polygon clips to paint and
pointer observations. [Controller live fades](../reference/animation-controller.md#decisions-and-transitions)
keep bounded outgoing graph clocks advancing, while destination events/root motion
retain exclusive gameplay authority. These are bounded extensions: no recursive
view graph, alpha-texture masks, animation inertialization or automatic gameplay
input policy is implied. See the guides for commands and fixture scope.
The [recorded acceptance](../evidence/presentation-surfaces-acceptance.json) pins source and
artifact hashes, device scope and cleanup; it does not certify later changes.

Finite GPU emitters also expose shared burst/drain/stop/restart behavior capabilities,
a finished condition and typed sequence cues. Ordered preflight accounts for pending
requests and intervening clears across owners. Isolated sequence preview advances
selected GPU targets only; saved continuation never reissues effects. See
[GPU controls](../reference/gpu-particles.md#behavior-and-sequence-controls) and the
[recorded acceptance](../evidence/gpu-controls-acceptance.json).

## Web platform host slice

Web ship export validates an optional project `platform.toml` against the selected game and packages its browser settings. The ship shell runs the shared `PlatformHost` driver in Wasm when its export carries
`platform.json` (`WasmPlatformHost`): session, clock, lifecycle and environment facts
reach the simulation as recorded messages in the platform reservation of the input lane,
the browser serves `consent.gather` and `consent.privacy_options` with a first-party
sheet (EI-031), and `analytics.event` effects reach a consent-gated, batched,
IndexedDB-queued HTTPS uploader. It is a minimal slice: ads, ATT, purchases and
notifications are unsupported in the browser, the Studio mock panel remains planned, and only
a local fixture endpoint has been exercised. PS-8 wires `ShipPersistence` to
`WasmPlatformHost`'s EI-438 commit barrier (`restorable_slots`, `committed`, `slot_retired`),
serves `persistence.flush`, and drives neutral paused steps (`neutral_step_due`) on
kernel-paused worlds. See
[web shipping](../guides/web-shipping.md#platform).

Mobile device-scale UI (MH-06): the mobile hosts rasterize the UI at the device scale
divided by the package's `ui_raster` divisor (default 1), read the pixel receipt `k` for the
UI grid and divisor table after a drawn frame, skip painting and upload when nothing changed,
and upload only the 64x64-pixel tiles that differ, drawing the overlay at an integer scale
from the safe-area origin. Aliased fonts and nearest images are package settings. The
`[ui.raster]` release-manifest table waits for the release manifest; until then the setting is
written by hand in `desktop.json`. Hardware crispness checks on phones are not claimed.

BETA-E2 (November 9, 2026) adds the EI-004 lite save path to the mobile host. An unrestorable quick slot (corrupt, incompatible or unreadable) now starts the handle in RECOVERY instead of failing `engine_host_prepare`; F4 `START_NEW` moves the top-level slot records to `saves/backup-N/`, keeps the newest three backups and runs a fresh game. The winit dev route takes `START_NEW` itself and logs it, and the exact slot is written every 30 s of ACTIVE time (the engine thread validates and captures the save, and a save worker thread serializes and writes it, because the disk write measured 45.75 ms p50 and 114.76 ms max on the AVD; the development report never waits for that worker; leaving ACTIVE still writes synchronously after draining the worker; a failed autosave is logged and counted, not a fault). These depart from the frozen `mobile-hosts.md` F4 ("an explicit player decision"), F1 (a recovery screen) and the 10 s autosave default, as approved by the developer. Restore-matrix steps 1, 2 and 4, EXPORT_SAVES, the I/O worker and `SAVE_IN_FLIGHT` remain MH-07's. Measured after the worker landed (AVD, 20 autosaves): engine-thread autosave cost p50 2.84 ms, max 19.66 ms; worker write p50 24 ms, max 109 ms (the 45 ms figures above were the old synchronous write).

## Platform commit barrier: restorable slots (EI-438-C, Nov 9, 2026)

The `engine_platform_host` driver, the `durable_view_of_progress` helper and the `DeviceLife` mock implement the EI-438 amendment (approved Nov 9, 2026 under the developer's delegation): `committed(&[(slot, &view)])` takes one save job and compacts once, `restorable_slots` replaces the retained set at each launch with views decoded from each slot's own envelope, `slot_retired` follows the slot's removal, and reward compaction is bounded by the running world's mark and waits for `restorable_slots` and `attach`. The mock lost its `unreported_commit` flag; the property gained the `J5` and `J5-live` oracles and three events (`PairSaveKilledBeforeCommit`, `RotatePairSave`, `RetireSlotWhileDown`), and crash windows cw18 and cw19 are in `crates/engine_platform_host/tests/crash_windows.rs`. MobileCore (MH-07 with MH-09a) and the web ship host (PS-8) call `restorable_slots`, `committed` and `slot_retired`; the native desktop player (PS-7) makes its host calls later.

## Android shell over the ABI (MH-04a, Nov 10, 2026)

The Gradle template route (`--package aab`, lab and internal) now runs a Kotlin `EngineActivity` over the Engine Embedding ABI: `EngineNative` (registered by `JNI_OnLoad` in `native/mobile/jni.rs`, J1-J6), `EngineHost` (prepare on a worker, `poll` as the binding call, `EH_BUSY` re-posting), a `SurfaceView` with a synchronous `surfaceDestroyed` handoff, `Choreographer` frames while `setFrameRate` is non-zero, `WindowInsetsCompat` insets, the back callback toggled by `EH_STATE_WANTS_BACK`, audio focus, `onTrimMemory`, thermal, battery-saver, animation-scale and font-scale reporting, a splash held until `EH_STATE_PRESENTED`, and the fault screen with Restart. The registration seam is the `engine-services` Gradle module and the generated `GeneratedModules.kt`. The `--package dev` APK, the winit host and the v0 JNI functions are unchanged. Predictive back, 16 KB checks beyond the link flag, restore screens, pacing policy and the production router belong to MH-04b, MH-07, MH-08 and MH-09. The `lab.overlay_proxy` Android module does not exist on main, so its seam port waits for the module merger (REL-4).

MH-07 (November 10, 2026) completes saves across updates on Android. `Saves::restore` runs the restore matrix: the exact slot when it decodes, its generation in `saves/mobile-host.json` is at least the progress generation and the policy is not `progress_only` (`engine export --restore`, an interim flag until REL-4); else the progress `auto` slot, then `previous`, through `PlayerRuntime::from_progress` (migrations in `progress::prepare`); RECOVERY (BETA-E2) when records exist but nothing restores; a move to `saves/foreign/<game_id>/` and a fresh start when the only progress items belong to another game; else fresh. A game without a progress contract ignores the generation check and `progress_only`, so its decodable exact slot always restores (EI-737). A progress restore moves the old exact slot to `saves/superseded/<build>/` (newest 3) inside the new run's first job that writes progress. An exact or progress restore first moves top-level slot records the store cannot read (corrupt, wrong identity or an unrecognised name), which would fail every later write, to `saves/superseded/unknown/`. Every trigger (10 s of ACTIVE time, every exit from ACTIVE, a flush request) is one save job on BETA-E2's worker: progress `previous`, `auto`, the superseded move, exact, then `mobile-host.json` (generations, run generation, `last_exit`); exit and flush jobs replace a queued unstarted job, `SAVE_IN_FLIGHT` holds until `poll` processes the completion, and the worker wakes the shell once per finished job. `services.rs` delegates the commit basis to the platform driver (`DurableView`): the launch set goes to `restorable_slots` at the first poll after every restore and START_NEW, and each job's successful progress writes go to one `committed` call after its exact slot or `mobile-host.json` landed; the journal is written after each enqueue, `restorable_slots` and `committed`. F4 `EXPORT_SAVES` copies `saves/` (64 files, 64 MiB) for the Kotlin fault screen, which now offers Retry, Export save and Start new; the template manifest gains the `FileProvider` and backup rules that include only `files/saves/` (`allowBackup` stays false). `storage.rs` skips `mobile-host.json` in listings. The Swift recovery screen, `launch.previous_exit` delivery and the journal on the worker remain for the iOS chain and MH-09a.

## Android release manifest and module merger (REL-4, Nov 10, 2026)

`engine export --target android --package aab` reads an optional `release/release.toml` (`engine.release@1`), enforces `release/history.json` freezes, merges the enabled host modules of `hosts/modules/` with the `engine.module@1` rules (sorted ids, identity-based conflicts, `module_channel`, `module_service_conflict`, `module_register_conflict`, placeholders from `release.toml` tables and the non-secret environment) into the manifest, the Gradle scripts and the Kotlin sources of the template, generates `THIRD_PARTY_NOTICES` under an in-tree licence allowlist (`deny.toml` carries the same list for REL-8), checks the game's declared disclosures, and writes export manifest version 2 (`android_apk` on lab, `android_bundle` on internal). `lab.overlay_proxy` exists for Android as an `EngineModule`. `verify-package` checks one name-based permission allowlist (the merged module permissions plus the androidx receiver permission) in both the APK and the bundle manifest, and the notices and disclosures hashes. iOS fragments, `config_files`, crash and analytics modules and the AD_ID removal key are not part of it.

## Validation policy tooling (PX-18c)

The lab request takes an optional `validation` (`"full"` or `{"periodic": N}`, `headless_profile` only), applied to the measured runs of the phone-side profile while the reference and warm-ups stay Full; the report's `headless.validation_policy` carries the last measured run's policy and Full/partial step counts. `lab_request.py build --validation` and `device-profile.py --validation` set it. `scripts/check-validation-shadow.py` replays a scenario, scene or recorded lab tape under `periodic:N` and under Full and fails on a masked fault, a fault outside the `N - 1` step window, or a hash difference; its `--self-test` catches a transient cross-entity violation in `scripts/fixtures/validation-shadow/`. AVD before/after measurements are local evidence, not a device acceptance record.

## Android predictive back, 16 KB checks and project export (MH-04b, Nov 11, 2026)

The Android template opts into predictive back (`enableOnBackInvokedCallback`), and the Kotlin shell logs `engine back consumed=<bool>` for each press its callback receives; the callback stays enabled only while `EH_STATE_WANTS_BACK`, so otherwise Android 15+ runs the system back-to-home animation (EI-626, EI-638). `scripts/check-16kb.py` checks `PT_LOAD` alignment and APK entry storage and alignment, and `engine verify-package` runs it in place of its own `llvm-readelf` loop; it also reads the back attribute and the `engine.dev_diagnostics` meta-data (true only on `lab`). `engine export --target android --package project --channel lab|internal` renders the Gradle project for both variants with the lab signing copy and the native library and stops before Gradle (`android_project` manifest). `scripts/check-android-back.py` drives the back check on an emulator. The 16 KB emulator run, the Play internal upload and the developer's install wait on I-MH1 and U-07.

## Android production packaging v1 and the `lab` feature (REL-5, Nov 12, 2026)

`engine_desktop` has a `lab` feature (`lab = ["mobile"]`, forwarded by `engine_android`, `engine_ios` and `engine_ios_scene`). Without it `Lab::open` is inert and the D1 report and input tape are never written, so a store build compiles the report out (closes EI-027 for Android and the host proof of EI-011); `--package dev` and `--channel lab` build with it, and `build-ios-scene-seed.py` and the iOS wrappers keep today's lab. `engine export --package aab` now serves `panel` and `store` beside `lab` and `internal` (one release build type named after the channel), `--no-debuggable` renders the lab build without `android:debuggable`, and the manifest records `debuggable` and `toolchain.features`. `release.toml` drives the adaptive icon (`[art].android_adaptive`, optional monochrome), the splash colour and image, `allowBackup` with generated backup rules (`[android].backup`) and `--restore` (`[channels] restore`), and checks `[channels].<name>.lab` and `.signing`. `engine verify-package` splits `debuggable` from `lab` and adds `lab_feature`, `signing_kind`, `symbols_full`, `billing_major` and `size_budget`. The Play Console look with the developer's upload key, the 16 KB-page run and DL-16KB on a phone stay with U-07/U-07b, I-MH1 and U-02.

## Presentation faults degrade on MobileCore (BETA-E5, Nov 2026)

Rule F5 of [the mobile host contract](../architecture/mobile-hosts.md#handle-states-and-faults): a mesh, texture, audio clip, material program or instance table that passed prepare admission and then cannot be had (absent from the index when game code references it, changed on disk, fails decode, or refused by the device) is recorded once per id in a fault set owned by MobileCore (`native/presentation_faults.rs`), logged as `presentation_fault kind=… id=… action=… reason=…` (at most 8 lines per frame), listed in the development report (`presentation_faults`, `presentation_faults_dropped`, `presentation_fault_injection`) and left out of the frame. `Resources::new_degrading` records instead of failing and drops the id from every ledger owner; rows, particles and trails that reference a degraded id are filtered with `SceneRenderer::render_asset_ids` before the draw (a material map is cleared and the row draws its flat colour; a configuration row is never skipped), a UI image paints a placeholder in its unchanged rect, and `NativeAudio::sync_lenient` silences a voice whose clip is not loaded (a clip that is in the package but not resident yet is logged once as `not_resident` and plays when it arrives). `Engine::step` errors (including animation clips and the presentation phase), prepare admission, budget, GPU validation, device loss and fonts stay F2 `runtime_error`; the desktop window stays fail-closed; no file under `engine_core`, `engine_model`, `engine_features`, `engine_runtime`, `engine_render`, `engine_web` or `hosts/abi` changed. The optional lab request field `presentation_faults` (lab builds, `play` and `soak`) fails the first resource of each listed kind on purpose. Evidence: `mobile_presentation_faults.rs::degrade_keeps_running_and_state` (A/B at an equal tick, background and resume, the post-prepare corruption case), the unit tests in `presentation_faults.rs`, `native::resources`, `native_audio` and `native_ui`, and `scripts/check-presentation-faults.py` on the Android emulator.

## Platform bindings loader, doctor stage and Android `platform.json` (PS-6a, Nov 2026)

`engine_cli::export::platform` is the one `platform.toml` loader (web ship export, Android export, doctor). The doctor adds a `platform` stage with codes derived from the issue path ([project doctor](../guides/project-doctor.md#platform)); Android exports validate the bindings before any compile and write the narrowed, flat `player/platform.json` ([mobile exports](../guides/mobile-exports.md#platform-bindings-playerplatformjson)); the module merge resolves `PLATFORM_ATT_USAGE` and `PLATFORM_ATT_MARKDOWN_USAGE`. A bindings edit changes `source_hash` and `presentation`, never `identities.simulation` (`platform_identity` test). The mobile host does not read the file yet.

## Exactly-once and determinism audit (PS-10, Nov 2026)

[The PS-10 audit](../audits/ps-10-exactly-once.md) maps I1–I13, J8 under PX-18 and MobileCore's commit barrier (M1–M5) to tests with a saved mutation each, attacks the driver (`engine_platform_host/tests/audit.rs`) and MobileCore through the ABI (`engine_desktop/tests/mobile_platform_audit.rs`), and sweeps `engine_platform/src` for nondeterminism. `before_step` now floors across a seq the journal no longer holds, only for the first journal entry of a step (EI-425: a superseded redelivery stalled a restored world), and the `DeviceLife` oracle counts one grant per ad show (EI-442). MobileCore's journal cadence (EI-790, fix package MH-07b) is open.

## Scenario `platform` section and resolved tapes (PS-5, Nov 2026)

`ScenarioRequest.platform` runs the mock `PlatformHost` around every frame in `engine_cli/src/scenario/platform.rs` and returns the resolved tape; assertions, continuation and `engine verify` parity run on it ([scenario inputs](../guides/scenario-inputs.md#platform-section)). `engine change` and profiling refuse such scenarios. The fixture's `tests/platform-session.scenario.json` is the Wasm half of I1 (consent, clock, lifecycle, analytics); Wasm grant parity moves to PS-9.

## Android Back at the root keeps the activity (EN-38, Dec 2026)

`EngineActivity` now registers an always-enabled lower-priority callback that calls `moveTaskToBack(true)`, and the engine's callback (still enabled exactly while `EH_STATE_WANTS_BACK`) does the same when the engine does not consume the press, so Back at the root sends the task to the back and keeps the activity, as the winit route does (EI-925). `scripts/check-android-back.py` now fails when Back finishes the activity: it reads `dumpsys activity activities` before and after, rejects a CLOSE transition, and has an opt-in `--relaunch` (EI-926). MH-04b's "Android 15+ runs the system back-to-home animation" no longer holds for the Kotlin shell.
