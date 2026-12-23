# Native desktop player

`engine export --target macos|windows|linux` packages a Rust
application that runs `engine_runtime` and draws through the shared
`engine_render::SceneRenderer` on an OS GPU surface. Tao supplies the window and
input events; CPAL supplies audio output. No browser, WebView, JavaScript runtime
or loopback server runs inside this player. It is the default desktop backend
(`--backend native` states it explicitly); the WebView shell is opt-in. See
[desktop packaging](desktop-exports.md) for both routes.

## Build and export

Build on the destination OS and architecture with the pinned Rust toolchain and
native linker. A macOS build requires Xcode Command Line Tools. Windows requires
MSVC build tools; the native player itself does not require WebView2. Linux
exports the same player on Vulkan (`--target linux`). Cross-compilation and
universal macOS binaries are not export targets here. Device acceptance is
recorded for macOS Metal and Windows DX12; see the limits below before relying on
another host.

```sh
cargo build -p engine_cli --locked
./scripts/build-web.sh
target/debug/engine export --project . \
  --scene examples/physics.scene.json --web web \
  --target macos --backend native \
  --app-id com.example.physics-workshop --app-name "Physics Workshop" \
  --app-version 1.0.0 --output exports/native-workshop-1
```

The output must be new. Use `--target windows` on Windows. CLI, MCP
`engine_export` and HTTP `/api/export` share the same `backend: "native"` option.
For an independent game, select its project and scene; the exporter links that
game's `application()` factory into the native executable. It checks the exported
catalog against the compiled factory and never substitutes the bundled game.
The first native export may download host dependencies through Cargo. Configured
offline builds require those dependencies to be cached; no separate native
warmup build is required.

While the paired web build is available the exporter uses the common web-export
operation to validate and stage complete scene/world content, assets and
application bindings, then removes browser files and Wasm from the delivered
native payload. That keeps the package bound to the release publication
(`application_build.build_id`). It is build tooling, not a runtime browser
dependency, and it is no longer required: with `--native-only`, or when the web
build cannot be produced on the host, export stages the same content with the
native application alone and omits `./scripts/build-web.sh` and `wasm-bindgen`
entirely. See [native export without the web
build](desktop-exports.md#native-export-without-the-web-build). Selected
development previews remain selected, and scene locks are released before
compilation.

`engine play` does not use that route for an independent game. It compiles the
game's native worker (`engine_project_native`) and the player for one profile,
`--profile release` (default) or `dev`, never the Wasm build or bindgen, and
publishes nothing under `.engine/builds`. The worker stages the same content
with the same admission and byte bounds, after re-checking that the source is the
one it was compiled from, and records `application_build.kind: "native_play"`
with the profile, source hash and identities in the package manifest. Release
play shares the worker and player caches of `engine build` and `engine export
--backend native` (`.engine/target/release`, `.engine/desktop-target/<host>/release`);
dev play shares the dev worker cache (`.engine/target/debug`) and builds its player
under `.engine/desktop-target/<host>/debug`. A fresh game's first play reconciles the
scaffold's seeded `Cargo.lock` the way `engine build` does, so it needs no earlier
build. Native/Wasm parity stays with `engine export` and the parity scenarios.

The package manifest lists the player executable among its payloads under its own
bound instead of the 128 MiB per-file payload bound: 128 MiB for a release player
and 256 MiB for a dev player. Player content keeps its 256 MiB bound, so a whole
package holds at most 384 MiB (release) or 512 MiB (dev). A dev player is built
unoptimised with its symbol table (a real game's is over 128 MiB: Hoardkeeper's is
164 MB), and the profile is not changed to shrink it:
the dev environment already sets `debug = 0`, stripping symbols would remove
backtrace names, and `CARGO_PROFILE_*` variables are identity inputs, so setting
them would split the dev identity from `engine feedback`'s.

`engine play --data-dir PATH` resolves a relative PATH against the current directory
before any build, applying `..` and symbolic links as the filesystem does to the
existing part of the path. The player creates the missing tail, which may not contain
`..` (`invalid_play_options`, before building), because the player itself refuses
`..` and symbolic links in its save directory.

Packages use the same portable layouts as WebView exports: a macOS `.app` or a
Windows directory containing `engine-game.exe`, `desktop.json` and `player/`.
Payload files are bounded and hashed before use. Launch the `.app` or executable;
no development service is needed. Exports remain unsigned; installers, signing,
notarization and automatic updates are separate distribution work.

## Runtime and devices

Simulation, registered game systems, world sessions and exact save validation run
in the existing Rust runtime. Rendering consumes their read-only presentation;
the native host does not reimplement game rules. Device adapters have a smaller
supported surface than the browser player:

| Area | Native contract |
| --- | --- |
| Input | Keyboard, mouse and normalized controllers use authored `InputMap` bindings and the shared Rust mapper. Short presses survive until one fixed sample. World-XY PointerAxis values are available only with a 2D camera; a perspective or general orthographic 3D camera produces no XY pointer. Separate [camera-ray/plane bindings](../reference/pointer-input.md) support 3D aiming. Unlocked mouse deltas and downward-positive wheel use logical pixels. Explicit opt-in [relative capture](../reference/pointer-input.md#optional-relative-pointer-capture) uses device-relative units after a primary gesture; it is released by Escape, focus/UI capture, pause and save/load. Focus loss, load and pause clear captured input; stale OS key repeats cannot resurrect a cleared key. [Controllers](../reference/controller-input.md) add explicit player claims, rebinding and capability-checked feedback; macOS rumble and desktop touch are unsupported. |
| UI | Shared Rust layout, clipping, scrolling, resource-bound text and embedded-font rich text; button, hold and stick controls, pointer hit testing and keyboard focus. Shared [focus scopes](../reference/ui-focus.md) constrain nested dialogs and block background input; device focus resets on load. [Anchored popups and tooltips](../reference/ui-popups.md) share Rust placement and hover/focus delays; device activation resets on load, blur and pointer departure. Typed text/toggle/slider/select/list widgets and [virtualized collections with item drag/drop](../reference/ui-collections.md) submit shared guarded input; authored fonts use shared Rust glyphs. Images, nine-slice panels and state themes share layout with the browser. Committed OS text is supported; no clipboard integration or accessibility tree. See [UI visuals and bounds](../reference/ui-visuals.md). |
| Audio | Immutable mono/stereo WAV, FLAC, MP3, AAC-LC ADTS and Ogg Opus mapping-family-0 clips; [shared codec bounds](../reference/audio.md#compressed-formats-imported-impulses-and-explicit-rooms) apply. Shared resolved mixer/legacy-source gain, pitch, loop phase and music-group admission. Spatial sound uses explicit equal-power stereo panning and the shared distance law, with explicit listener or camera/origin fallback. Immutable segmented streams use [bounded background loading](../reference/audio.md#native-desktop-streaming). [High/low-pass, compression and shared resolved occlusion](../reference/audio.md#native-desktop-dsp) are supported. Independent speed, reverb and rooms are rejected, including dormant cues. Device envelopes and PCM are not identical to Web Audio. |
| Saves | Existing runtime envelopes and app-scoped atomic native storage. Candidate simulation, assets and device capabilities are admitted before replacing the current runtime. A successful load pauses and resets device capture/audio phase. |

The shared UI overlay is limited to 4,096 pixels per side, 32 MiB RGBA and
32,768 glyphs (including 32 reserved for a drag caption when sources are present).
Shared [drag feedback](../reference/ui-drag.md#transient-feedback) paints captured identity and
compatible destination/placement without changing simulation. Native windows cap each logical side at 2,896 pixels so every
allowed resize fits that budget; HiDPI framebuffer size follows GPU limits.
Audio shares a 64-voice pool across legacy sources and the mixer, with a 128 MiB
decoded/reserved clip cache and the shared 32 MiB per-file bounds. Missing output
devices and unsupported content return errors; no silent null device is counted
as working output. Native panning is not browser HRTF, and output samples are not
promised to match Web Audio.

The audio callback never changes game state. It linearly resamples PCM, follows
resolved gains/pitch, clamps device output and retains continuous device phase
between updates. Pause is silent; resume, load and explicit reset reconstruct
logical phase. Callback counts, nonzero samples, contention and device errors are
diagnostic observations, not checkpoint fields or proof of audible speakers.

Shared [resource loading and lifetime](../architecture/resource-loading.md) now retains only owned
scene resources on devices. Native workers read and decode in the background;
active/candidate pins protect travel and save loading. Package verification and
initial device admission remain synchronous. Later mesh/texture device transfers
are staged over host turns with a 2 MiB byte cap and 2 ms soft yield target;
allocation, binding creation and material compilation remain nonpreemptible.
Reports distinguish reserved/retained bytes and transfer/admission timing.

Native [terrain and tile page loading](../architecture/resource-loading.md#native-terrain-and-tile-pages)
uses bounded background workers and the shared guarded runtime candidates.
Required pages hold ticks while the current scene remains drawable; cancellation
or failure pauses an active request until resume retries it. Saved terrain edits
survive eviction and return. Page admission preserves input/UI ownership; travel
and save loading retain their existing capture-reset behavior. Startup still
verifies all packaged pages and admits initial geometry before opening the window.

## Player controls and saves

- **F5** writes the `quick` slot without changing the running/paused state.
- **F9** validates and loads that slot, then leaves the game paused.
- **Escape** cancels pending travel/save/page loading first. When paused, it resumes without dismissing an active modal. While running, an active modal consumes it and receives its `back_action` pulse; otherwise it releases UI focus first, then pauses. Pass `--game-owns-escape` (or bind `"Escape"` in the scene's `engine.input_map@1`) to opt out of host Escape pause so the game's own pause menu handles Escape while keeping UI interactive.
- **Alt+Enter** toggles borderless fullscreen in interactive play (launch with `--fullscreen`, `--borderless`, or `--present-mode fifo|mailbox|immediate|auto`).
- **F3** toggles the opt-in host performance overlay (or launch with `--fps-overlay`): displays FPS, frame time, tick time, entity count, zero-alloc 120-frame percentile telemetry (`P50 / P95 / 1%LOW` + active present mode tag `MBX` / `FIFO` / `IMM`), zero-alloc `SceneRenderer::frame_stats()` telemetry (`RenderFrameStats`: `sprite_quads`, `culled_sprites`, `sprite_batches`, `shadow_culled_draws`, `ui_upload_mode`/`ui_upload_bytes` for sub-rect HUD and 64×64 dirty-rect partial UI uploads, `present_mode`, `backend`), and a color-coded frame-time sparkline graph (green `<= 16.7 ms`, yellow `<= 33.3 ms`, red `> 33.3 ms`, with a 16.7 ms 60 Hz reference line). The overlay is host-drawn presentation only and never enters simulation state; native `--report` JSON also records structured `frame_time_stats` (`samples`, `avg_ms`, `p50_ms`, `p95_ms`, `p99_ms`, `fps_avg`, `fps_1pct_low`, `present_mode`).

The window title shows the paused state and the resume control. Missing,
corrupted or incompatible saves leave the current game intact and display an
error in the title; a successful save control clears it. Loading the same scene
preserves the host's fallback camera framing, while authored cameras continue
to follow the restored simulation.

Focus loss or a hidden window suspends host stepping and silences device output.
Returning does not replay background wall time. This is separate from the
checkpointed global pause state. Game input still follows the shared
[input-context](../reference/input-contexts.md) and [time-domain](../architecture/time-domains.md) contracts.
Applications without registered player controls use host-only pause, matching
the browser fallback; their simulation, including independent clocks, stops
entirely while paused. Register player controls to retain domain-aware paused
stepping and checkpointed pause state.

Save directories are `~/Library/Application Support/APP_ID/saves/` on macOS,
`%LOCALAPPDATA%/APP_ID/saves/` on Windows, and `$XDG_DATA_HOME/APP_ID/saves/` (or
`~/.local/share/APP_ID/saves/`) on Linux. Keep `app_id` stable. Exact saves retain
their simulation/catalog/content compatibility checks and run full-world validation
(F7) before writing; they are never migrated. A record that must survive a game update
or a new launch is [durable progress](#durable-progress).
See [storage and envelopes](desktop-exports.md#saves-and-runtime-boundaries).

### Game-raised desktop host requests

Deterministic game systems cannot open files directly, so the native desktop player
processes three opt-in post-tick `GameEvent` requests (up to 8 per tick) strictly
after simulation stepping without mutating world or checkpoint state:

- **`host.save`**: emit `world.emit("host.save", entity_id, None, message)` where
  `message` is either a slot name (`"autosave"`, or `""` for `"quick"`) or JSON
  `{"slot": "autosave", "label": "Run End"}` (`slot`: `1..64` ASCII `[A-Za-z0-9_-]`,
  `label`: optional `1..64` bytes). The host runs full-world validation and writes
  an atomic checkpoint save to that slot in `SaveStore`.
- **`host.save_progress`**: emit `world.emit("host.save_progress", entity_id, None, "")`,
  or a `message` of `{"label": "Run 7"}` (`1..64` bytes without control characters). The host captures the game's
  durable record from the state after the tick and writes it for the next launch; see
  [durable progress](#durable-progress). Several requests in one tick save once.
- **`host.write_document`**: emit `world.emit("host.write_document", entity_id, None, message)`
  with JSON `{"name": "run-log", "document": { ... }}`. The host atomically writes
  the bounded JSON document (at most 1 MiB per file, 64 documents max, safe ASCII
  `[A-Za-z0-9._-]` stem with path traversal and Windows reserved names rejected) to
  `<data_dir>/documents/<name>.json` via `SaveStore::write_document`, isolated from
  the 64 checkpoint save slots.

These requests run in interactive windowed play and in `--offscreen` runs when
`--data-dir` is explicitly supplied; offscreen runs without `--data-dir` remain
read-only with respect to save storage. Invalid requests increment
`host_requests.failed` in the report without corrupting simulation state. A failed
request ends a scripted or offscreen run; interactive play goes on.
`host_requests.progress_saves` counts the records written.

### Durable progress

A game that registers a [`ProgressContract`](../architecture/progress-saves.md#register-the-game-contract)
keeps a small record of its own (unlocks, high scores, campaign settings) from one launch
to the next. The player restores it by itself at launch and saves it when the game asks.
A game without a contract is unaffected: nothing is read, and its `host.save_progress`
fails with `progress_unsupported`.

#### How a game uses it

```rust
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Record { best: u32 }

fn install(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_resource("mygame.record@1", Record::default(), |_| Ok(()))?;
    builder.register_progress(ProgressContract::new::<Record>(
        "com.example.mygame",
        1,
        json!({"type": "object"}),
        |_| Ok(()),
        |world| world.resource::<Record>().cloned().ok_or("Missing record".into()),
        |record| {
            let mut resources = ProgressResources::new();
            resources.insert("mygame.record@1", record.clone())?;
            Ok(resources)
        },
    )?)?;
    Ok(())
}

// In a system, on the tick the record changed:
world.emit("host.save_progress", entity_id, None, "");
```

At the next launch `Record` holds the saved value before any startup system runs. A world
game registers it with `register_session_resource`, so that it also crosses scenes. Startup
must not reset the resource. Raise the schema version and add a migration when the
serialized shape changes.

#### Save

The host writes the record to the progress `auto` slot, and the `auto` it replaces becomes
`previous`: the slots, ids and store of the
[mobile hosts](mobile-exports.md#saves-across-updates), under one file lock and with atomic
files. A record whose data (the game's and the engine's durable sections) equals the one on
disk is not written, so the two slots never become copies of each other. A request made on
the tick a world transition starts waits for the transition.

A write the save directory refuses (a full disk, a file another program holds) is not lost
with the request: the player reports it once, tries again every five seconds with the newest
state, and once more when the run ends or a load replaces it. Only what is still unsaved then
is gone, and the player says so. In a scripted run the first failure ends the run.

The write is synchronous and flushed to disk before the next tick, so ask when the record
changed at a natural pause such as the end of a run, not every tick: then each tick waits for
the disk, `previous` is one tick older than `auto` and no reserve, and the player says so once.
Saves are not joined, because a crash would lose the later one. The mobile hosts ignore the
request: they save on their own cadence.

#### Launch

An ordinary launch restores `auto`, else `previous`, else starts fresh. The record goes
through the contract's migrations and its preparation hash into a fresh entry of the packaged
scene, or of the packaged world's entry scene, before startup runs. It does not continue the
old run: the tick is 0. No record means the same fresh start as before.

A record can also break the game that restores it. A panic in a migration, `resume` or a
startup system rejects the slot like any other failure (not in a build with
`panic = "abort"`). An interactive launch marks the record it restored until 120 ticks ran or
the player closed the game; after two launches in a row that ended before that, the next one
skips the record with one line and goes on to `previous` or a fresh start. Another release
tries it again, and so does `--restore-progress`. A crash after the first 120 ticks is not
noticed. Scripted runs neither set nor read the mark.

**Seed.** A restored run uses the seed in the record, which is the seed of the run that saved
it, as `engine progress` verification does. Every ordinary desktop launch uses seed 1, so in
practice both are 1 and restoring neither adds nor removes variety. A game that wants another
random run each launch derives it from its own record (a run counter) or from the tick of the
first input.

#### Nothing is replaced unseen

A run replaces freely only the `auto` record it started from or wrote itself. Any other
`auto` is copied to `<data_dir>/progress-kept/<app_id>/` first, and is not rotated over
`previous`. The same holds for a `previous` that could not be restored. This one rule covers:

- a record the launch could not restore: a bad checksum, a newer schema or envelope format
  after a downgrade, a failed migration, a candidate the runtime refuses. It stays in its slot
  until this run saves, so going back to the newer version without saving loses nothing;
- a record that a startup system changed. The player says so at launch: usually it is a
  mistake in the game, and the first save would wipe the record;
- **F9**: an exact save can bring back an older record. The loaded world decides, so the next
  save makes its record the current one and keeps the newer one aside. Loading writes nothing,
  and loading a save that holds the record on disk changes nothing. F5 and F9 are in every
  native game, so **a quick load rolls permanent unlocks back** for the player. A game that
  cannot accept that keeps its unlocks monotonic itself, or leaves exact saves out of its own
  menus and documents;
- a start that ignored the record (`--fresh-progress`, or a scripted run);
- a record written meanwhile by another process.

A slot file that holds no record (damaged, or another game's) is moved there at launch,
because it would fail every other save. A file that cannot be opened stays: its cause may
pass, and the launch after that has it back. If it still cannot be opened when a save is
tried the second time, it is moved, so that one locked file does not end all saving.

Kept files are named `000002-auto-quick-load.json`: a number, the slot and the reason
(`unrestorable`, `startup`, `quick-load`, `fresh-start`, or `replaced` by another process or
`--restore-kept`). Bytes already there are not kept twice. Of each reason the first file and
the seven newest stay, so a common reason cannot push out a rare one. The player prints each
kept file, each slot it could not restore with the reason, and each removal, as one line on
stderr. To bring one back, start the game once with the flag that line names:

```sh
MyGame.app/Contents/MacOS/engine-game --restore-kept 000002-auto-quick-load.json
```

It goes through the same preparation and checks as a slot, becomes the current record on the
first tick, and the record it replaces is kept in turn. A record that cannot be restored ends
that launch with the reason.

A scene hot reload enters with the saved record, as a relaunch would. Co-op sessions neither
restore nor save.

#### Flags and proofs

| Launch | Restores | Saves |
| --- | --- | --- |
| Interactive | yes | yes |
| Interactive with `--fresh-progress` | no | yes |
| Interactive with `--restore-progress` | yes, also a record marked by two crashes | yes |
| `--restore-kept FILE` (a scripted run needs `--data-dir`) | that kept record | yes, on the first tick |
| `--script`, windowed or `--offscreen`, with `--data-dir` | no | yes |
| The same with `--restore-progress` | yes | yes |
| `--script` without `--data-dir` | no | no |
| Co-op | no | no; a request fails |

The simulation of a scripted run therefore depends on its tape alone unless it asks for the
record. Without `--data-dir` it never opens the player's progress slots. With it the run
replaces the `auto` in that directory like any other and keeps the former one aside, so give
proofs a directory of their own. `--restore-progress` in a scripted run requires `--data-dir`.
Two of the three flags together, and any of them with co-op or `--verify`, are refused.
`engine play` does not forward them: give it a fresh `--data-dir` to start over.

Windowed and offscreen reports carry a `progress` block, `null` without a contract:

| Field | Meaning |
| --- | --- |
| `start` | `restored`, `empty` (no record), `rejected` (records, none restorable) or `not_requested` |
| `restored_from`, `preparation_hash`, `source_schema_version`, `target_schema_version` | The slot, or `kept`, the admitted preparation and its migration; `null` unless restored |
| `seed` | The seed the run started with |
| `fallbacks` | `{slot, reason}` of each slot that was tried and not restored |
| `changed_at_startup` | A startup system left another record than the one restored |
| `stores` | Whether this run writes the slots |
| `requests`, `writes`, `unchanged`, `not_stored` | Requests, and what became of the saves |
| `failed_attempts`, `waiting` | Writes the save directory refused, and whether the last request was still unsaved at the end |
| `too_frequent` | Ten changed records in a row were written less than a second apart |
| `kept`, `kept_files` | Records put aside in this run, and the last 8 of their paths |

Native host integrations expose runtime rebinding through
`NativeInput::rebind(world, InputPreferences)`. Populate each override with its
observed map/binding index, original `expected` binding and replacement; the call
validates the complete candidate, returns bounded conflicts, and resets held input
before installing it. Use `SaveStore::put_input_preferences(input.preferences())`
after successful installation and `SaveStore::input_preferences()` at launch.
Preferences use a bounded atomic file named from the app namespace, separate from
save slots even when apps share a custom data directory. The shipped acceptance
tape exposes the same operation as `{"op":"rebind","preferences":...}`; the
stock player does not include an interactive rebinding screen. A game host can
provide that screen using these public APIs without modifying authored maps or
checkpoint data.

## Desktop performance and frame pacing

Windowed native desktop builds (`kiln play`, `kiln export --backend native`)
apply a dedicated desktop performance path while preserving bit-exact simulation
and checkpoint parity with Wasm:

- **Discrete high-performance GPU selection**: windowed native surfaces
  (`backend == "native"`) request `wgpu::PowerPreference::HighPerformance` by
  default so dual-GPU laptops and desktops pick the discrete GPU rather than
  integrated graphics, automatically falling back to the opposite preference if
  no matching adapter is available. Set `KILN_GPU_POWER=low` or
  `KILN_GPU_POWER=high` (case-insensitive) to override selection on native
  desktop; offscreen, mobile, and browser paths retain `LowPower` by default.
  `ArenaRenderer.capabilities_json()` reports the active `"power_preference"`
  (`"high_performance"` or `"low_power"`).
- **Low-latency swapchain pacing**: `kiln play` defaults to
  `--present-mode auto` (selecting `Mailbox` when supported, otherwise `Fifo`;
  explicit `--present-mode fifo|mailbox|immediate` overrides it). Swapchain
  configuration pairs `Mailbox`, `Immediate`, and `AutoNoVsync` with
  `desired_maximum_frame_latency = 1` for minimum 1-frame input-to-photon
  latency, and pairs `Fifo`, `FifoRelaxed`, and `AutoVsync` with `2` for smooth
  vsync pacing without pipeline stalls, skipping redundant `surface.configure`
  reconfigurations when neither mode nor latency changes.
  `capabilities_json()` reports `"desired_maximum_frame_latency"`.
- **Zero-sleep adaptive event-loop pacing**: active visible desktop gameplay
  (or active co-op) drives the Tao event loop with `ControlFlow::Poll` instead
  of an artificial OS timer sleep, letting GPU vsync pace cleanly at exact
  60/120/144/240 Hz monitor refresh rates and allowing `Mailbox`/`Immediate`
  frames without Windows 15.6 ms timer quantization drops. Idle states step down
  automatically: `16 ms` wait when visible and paused (solo), `8 ms` when hidden
  during active co-op, `50 ms` when hidden/minimized solo, and `8 ms` during
  `--script` acceptance runs.
- **Zero-alloc steady-state per-frame caches & sub-rect F3 HUD**: the desktop
  player caches particle and trail extraction buffers keyed by simulation world
  state (skipping scans completely when those components are absent), skips
  redundant `NativeInput::validate` scans on interpolated 120–240 Hz render
  frames, caches UI view surfaces by `(paint_key, scale)` alongside
  `set_ui_views` equality fast-skip, caches physical `surface_size` on resize /
  recovery, and uploads only the union sub-rect of the F3 performance overlay
  via `set_ui_overlay_region` rather than copying and scanning the full RGBA
  framebuffer (while continuously updating a zero-alloc 120-frame stack-sorted
  P50/P95/P99 & 1% low FPS ring buffer surfaced both on the F3 HUD and in
  native `--report` JSON under `frame_time_stats`). UI dirty-rect detection
  (`crates/engine_desktop/src/native/ui_upload.rs`) uses a single-pass
  row-skipping, bound-pruning (and parallel large-surface) scan, while reusable
  `PreparedPerfHud::prepare_into` scratch buffers (`window_hud.rs`) eliminate
  per-frame F3 HUD `String`/`Vec` allocations. `Player` (`window/`) wires
  `engine_features::ParticleExtractionScratch` and `extract_trails_into` for
  zero-alloc steady-state particle and trail extraction, and surfaces 2D
  `culled_sprites` telemetry on the F3 HUD and native `--report`. The native
  audio mixer hoists per-voice resampling invariants outside inner stereo chunk
  loops while preserving bit-exact PCM output.
- **Multi-core desktop startup asset decoding**: native desktop (non-degraded)
  raises concurrent background decoding to `pool().worker_count().clamp(2, 8)`
  (retaining `2` on mobile/degrade), parses audio headers and material program
  dependencies in parallel across `engine_model::parallel::pool()` in
  deterministic `BTreeMap` order, and uses short `yield_now` + `200 µs` startup
  backoff instead of coarse 1 ms sleeps.
- **Full-speed `opt-level = 3` native release profiles**: `kiln new`
  (`crates/engine_cli/templates/workspace.toml`), standalone native export
  wrappers when the workspace omits `[profile.release]`, and flagship showcases
  (`examples/neon-swarm/`, `examples/sky-citadel/`) configure
  `[profile.release]` with `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`,
  and `strip = "debuginfo"` for full auto-vectorization and loop unrolling on
  desktop, paired with `[profile.wasm-release]` (`inherits = "release"`,
  `opt-level = "s"`, `lto = true`, `codegen-units = 1`, `strip = "symbols"`) so
  web Wasm payloads stay compact.

## Verification

For an independent manifest project, use
`engine verify --project ROOT --target macos --output NEW_DIRECTORY` (or run
`engine doctor --project ROOT` to inspect `host_native` backend info — `Dx12` on
Windows, `Metal` on macOS, `Vulkan`/XDG on Linux — alongside `wasm_bindgen`
resolution provenance and `native_only_ready` status). To replay an already-built
paired release across native and Wasm without rebuilding, run
`engine replay-release --project ROOT [--output NEW_DIRECTORY] [--gzip-snapshots]`
(also MCP `engine_replay_release` and HTTP `POST /api/replay-release`). `verify` combines
the shared build/tests/UI/native-Wasm checks with a native export, package
integrity, real GPU presentation and exact save/relaunch/resume. Start with
`--mode iteration` to skip exports and devices. See
[target selection and limits](game-verification.md#target-selection).

Use an interactive desktop with a working GPU and audio output device. These
checks use a small engine fixture, not a new game.

Native proof helpers reject a reported locked macOS console before building and
recheck before launching windows. A `native_desktop_locked` error means unlock
the Mac, keep it unlocked and retry with a fresh evidence directory. Headless and
package-only checks do not need this gate. An unavailable lock observation still
leaves actual GPU/audio/window checks mandatory; passing preflight is not device
acceptance. The latest closeout record
records passing macOS resource, upload, page and packaged save/relaunch checks.

```sh
cargo build -p engine_cli --locked
cargo clippy -p engine_desktop --no-default-features --all-targets --locked -- -D warnings
cargo test -p engine_desktop --features native --lib --locked
cargo clippy -p engine_desktop --features native,shell --all-targets --locked -- -D warnings
python3 scripts/check-native-player.py --output test-results/native-player-new
python3 scripts/check-desktop-export.py --backend native --output test-results/native-export-new
python3 scripts/check-native-pages.py --output test-results/native-pages-new
python3 scripts/browser/check-native-progress.py --output test-results/native-progress-new
```

Keep the default CLI build and no-default-feature check: native-feature builds
alone cannot catch accidentally unconditional imports of optional native APIs.

The helper builds the native fixture and matching release-Wasm replay, opens a
real native window, feeds scripted keyboard/pointer observations through the
shipped adapters, checks UI action delivery, renders, and requires OS audio
callbacks with nonzero samples and no device errors. It saves to disk, exits,
relaunches, loads paused and resumes. Captured inputs and controls are replayed
in Wasm with exact complete checkpoint/snapshot comparisons. A corrupted package
must fail before device startup.

Step traces pair post-step simulation state with the last painted UI frame.
Observe modal/focus changes on the next sample after redraw; do not assume those
device observations already describe a component changed by the same step.
Focus, save/load and controller-ownership resets also require a neutral input
boundary before a fresh press, preserving the shared release barrier. The
UI native follow-up records nested-modal, drag,
save/relaunch and exact replay evidence using these boundaries.

With `--script`, the tape exclusively supplies gameplay keyboard/pointer input;
ambient OS keyboard, mouse and wheel events cannot contaminate acceptance.
Focus, visibility, resize and close events still reach the real host. Ordinary
play without a script continues to accept live devices. Scripted checks therefore
do not establish physical keyboard/mouse coverage.

`--skip-build` reuses current fixture binaries and explicitly does not establish
build freshness. `--verify` on a packaged executable checks content/factory and
non-device admission without opening a window; its result says
`device_admission: "not_run"`. Neither replaces the actual window check. The
export check exercises public packaging, relocation, three real processes,
exact saved-state restoration, continuation and corruption rejection. Its
`--project ROOT --scene PATH` option verifies a custom application factory;
its own `--backend` option still defaults to `webgl`, so run it with `--backend native`
to exercise the default export route.

Exact parity here means authoritative simulation and saved continuation. It does
not mean identical GPU pixels, audio samples, physical keyboard/controller
coverage, Windows execution or a performance improvement. Retain the actual
reports for each build and OS; source-level support is not device acceptance.

The progress helper launches a small game with a contract several times against one save
directory, offscreen: the second launch shows the record of the first, a newer release
migrates it, the older release falls back and keeps the newer record, that record comes back by
name, and a damaged slot falls to `previous`. It needs a GPU and no unlocked desktop;
`--window` adds F5 and F9, and a record that crashes the game twice and is skipped. It has run
on macOS. CI compiles and unit-tests this code on macOS and Windows; nothing here has run on
Linux.

The page helper checks a small mixed terrain/tile fixture, worker cancellation,
edited residency, native saves and exact browser continuation. Its `--headless`
mode checks workers and real browser GPUs only. The original page record
retains its blocked window attempt; the completed macOS closeout
adds real native presentation, cancellation and disk-save continuation.

The recorded macOS acceptance also includes a
separate check with real OS keyboard and pointer events: movement, UI activation,
save/load, camera preservation and visible pause/resume state. This does not
establish controller coverage or audible speaker output.

Before building, check free space and `du -sh target test-results`; require at
least 12 GiB free. The fixture reuses SDK caches and creates no independent game
target. Reports, saves and bindings stay in its fresh output directory, with
proof cleanup in `finally`. Independent native game exports reuse that game's
`.engine/desktop-target`; bundled native builds reuse SDK `target`. The
generated `.engine/native-player` files are rewritten only when their bytes
change, because Cargo treats a newer `src/main.rs` mtime as a stale player and
would recompile it on an unchanged relaunch. Follow the
[storage policy](build-storage.md) when retiring proofs or reaching 8 GiB of SDK
build output.

Native desktop presentation uses the shared Rust local-TRS history also used by
Wasm. Ordinary window frames sample the retained fixed-tick bracket using the
accumulator fraction; scripted acceptance tapes use the latest pose. Cameras,
skin palettes and world UI use the same bracket. Restore/admission resets history;
input rays sample the camera last presented on the device, matching the browser.
These samples never change authoritative physics, snapshots or save values.

For GPU captures without a window or surface, use the bounded
[native offscreen capture](native-offscreen.md) script path. It retains the native
UI painter and shared sampled presentation, and never steps during capture.
