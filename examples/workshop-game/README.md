# Kinetic Workshop

A separate Rust game project that uses the engine as an SDK. Aim a marble launcher at the amber delivery lane, fire, and complete six deliveries. The target switches between three lanes after every success. This game has its own component catalog, registered actions, rules, resource state, native executable and Wasm application; it does not use `game_arena`.

## Choose the feature composition

Workshop ships with the full feature bundle. To try the smaller runtime schedule
in a local copy, set `default = ["focused-composition"]` in the `[features]`
table of `game/Cargo.toml`. The native game, browser game and Rust tests all use
that selection. It includes authored clips, audio, UI, input maps, prefab links,
property targets and tweens alongside 3D physics. The scene and game rules are
shared. Switching composition changes the catalog and schedule, so use fresh
exact-checkpoint slots for the selected build.

To measure both configurations from the engine repository, run
`python3 scripts/verify/check-workshop-cold-profile.py --compare focused-composition --output NEW_DIRECTORY`.
It selects the feature in a private copy and compares every declared scenario
and save observation. Pass `--baseline-first` with a second output directory
to reverse the run order.

Two opposite-order trials on one busy Mac measured the following full → focused
times with the same scene, 3D physics and two Cargo jobs. Warm scene feedback
is the median of eight edits. Completion is the median of three 1,000-tick runs
with a save at tick 450 and replay through the final tick.

| Measurement | Focused built first | Full built first |
| --- | ---: | ---: |
| Cold first assertion | 537 → 556 s | 692 → 698 s |
| Warm scene edit to assertion | 0.991 → 0.523 s | 0.960 → 0.749 s |
| Rust game edit to assertion | 6.11 → 3.30 s | 6.36 → 4.44 s |
| Completion with save replay | 3.70 → 2.20 s | 3.70 → 3.18 s |

All 13 declared native scenario records matched between selections, including
restored UI observations. Cold compilation took longer with the focused
selection in both trials. The repeatable benefit here was faster iteration
once the game had built.

## Run it

From the engine repository root:

```sh
cargo run -p engine_cli -- build --project examples/workshop-game
cargo run -p engine_cli -- test --project examples/workshop-game
node examples/workshop-game/tools/check_conformance.mjs
cargo run -p engine_cli -- dev --project examples/workshop-game --port 4182
```

Open the URL reported by `dev`. The command builds the project's native and browser applications, then watches Rust source and serves its scene editor. Rust 1.98.1, the `wasm32-unknown-unknown` target, and matching wasm-bindgen 0.2.129 are required, as for the SDK. `engine.toml` points to the local SDK through `../..`; Cargo dependencies are relative and the example can move with this repository.

Press **Play**, use **A/D** or **left/right arrows** to aim and **Space/Enter** to launch. On a gamepad, use the **left stick** and **button 0** (A on an Xbox layout). The authored **Launch** button emits the same action. Each new press launches one marble, with a 45-tick cooldown; holding launch does not fire repeatedly. The engine host's save/load controls retain score, aim, inputs held at save time, the marble pool, animation, audio transport and Rapier state. Release launch before firing again after restoring a save captured while it was held.

Press **F**, gamepad **button 1** (B), or the **Focus** button to widen the amber delivery gate for **180 gameplay ticks (3 seconds)**. The wider gate accepts deliveries up to 1.25 units from its center, making an off-center shot easier to recover; the ordinary limit is 0.65. Focus then recharges for **360 ticks (6 seconds)**. Its HUD shows ready, active and recharge time, and the gate visibly widens while active. Holding Focus cannot retrigger it: release and press again after it is ready. A press during recharge is consumed rather than queued. The Focus button changes its label and becomes muted and disabled while active or recharging; its bright border returns when ready.

**Focus Guide** opens a sliding modal panel with an explicit **Resume Workshop** button. The panel takes keyboard/controller focus and blocks aim, launch and Focus input, including during its closing animation. Gameplay time continues while reading. Exact saves retain the panel, its sampled animation position and the Focus recharge; loading an open panel focuses Resume Workshop again.

**P/Escape** pauses and resumes through the engine's shared player controls when game input is available. While running, the Focus Guide consumes Escape and stays open; use Resume Workshop to close it. In the native player, Escape resumes a paused game before routing to the panel, so loading an open guide remains resumable without dismissing it. Pause freezes the ability, recharge, physics and simulation clock. Exact saves retain its timer and held-input latch, including saves during active Focus or recharge; releasing and pressing again is still required after a held-input restore. Focus uses the engine's saved one-shot timers on a fixed 1x gameplay domain and retires each completed timer before starting the next. Restart resets the ability along with the game.

The browser must receive a user gesture before audio can play. Audio output and physical gamepad hardware require browser/device testing; deterministic input mapping and audio transport run in Rust. The scene supports WebGPU and the renderer's WebGL2 profile.

## Verify a change and package it

To check how the gate advances after a miss, run the focused regression from the SDK root:

```sh
target/debug/engine feedback --project examples/workshop-game \
  --request examples/workshop-game/tests/missed-delivery.scenario.json
```

The first shot misses and leaves the gate in the center. The scenario saves at
tick 100, aims back at the center and scores on the second shot. Both the original
and restored runs should finish with one delivery and the gate at −2.
The [trial record](../../docs/guides/playtest-recording.md#workshop-missed-delivery-trial)
shows how this case was derived from browser input.

Workshop builds with 3D physics and two Cargo jobs. The game sets
`[build].physics2d = false` and disables runtime defaults in both application
wrappers. Exact checkpoints from the previous two-solver configuration require
that build. See the [solver selection guide](../../docs/architecture/build-identities.md#omit-2d-physics-from-a-3d-game)
and [Workshop verification timings](../../docs/history/first-run-builds.md#measure-first-wasm-verification-with-3d-only-physics).

Engine commands read the project's build settings. There is no need to carry `CARGO_BUILD_JOBS` between build, discovery and
verification. Set `[build].jobs` in `engine.toml` to change that limit; genuine
compiler configuration changes still invalidate the build.

```sh
target/debug/engine verify --project examples/workshop-game --mode iteration \
  --output test-results/workshop-iteration-01
target/debug/engine verify --project examples/workshop-game \
  --output test-results/workshop-web-01
```

Each output directory must be new. Iteration runs the declared tests, measured
HUD checks at desktop/portrait/landscape sizes, and exact native/Wasm save
continuation. Full web verification also exports a release package and runs
`tools/check-player.mjs` on WebGPU and WebGL: real aim/launch input, six deliveries,
a paused save across page reload, continuation to victory, and restart.
A separate developer browser proof, [`tools/check-focus.mjs`](tools/check-focus.mjs), checks physical F/button input, visible Focus feedback, pause, IndexedDB save/reload, recharge and restart against a current dev Studio service. It complements the headless native/Wasm scenarios and does not claim full release-package acceptance.

[`tools/check-interactive-ui.mjs`](tools/check-interactive-ui.mjs) adds changing
button styles, modal focus/input blocking, saved opening motion and cooldown
continuation in portrait and landscape on both browser backends. Pass `--url`
with the running development service, `--build-id` with its current publication
ID, and `--output` with a new evidence directory. It uses real mouse/keyboard
events and the public Studio Pause control to sample the short animation; it
does not change runtime state through a test-only game API. See the
[composition guide](../../docs/guides/interactive-ui.md) for wiring and ownership.

The hook retains a short instrumented frame profile; it is not a sustained
performance benchmark or physical mobile-device test.

For native macOS packaging and GPU/save/relaunch acceptance, run the same command
with `--target macos` and a fresh output while the Mac is unlocked. Neither web
acceptance nor headless native tests establish native window acceptance. After
all proof processes stop, inspect this example's generated storage with
`python3 scripts/clean-build-artifacts.py --project examples/workshop-game`.

## What lives where

- `game/src/panel.rs`: the Workshop guide policy, ready/recharge button presentation and saved open/close latches. It uses shared UI styles, modal routing and runtime property tweens.
- `game/src/lib.rs`: an ordinary `WorkshopPlugin`, the `workshop.marble@1` component, `workshop.state@1` resource, logical input actions, launcher control, scoring, and game events. Physics runs after controls; scoring runs after physics and before UI/audio updates. Every mutable game field is serialized.
- `scenes/main.scene.json`: authored playfield, rails, three delivery lanes, a launcher, keyframed beacon and target, bound HUD text, action button, keyboard/gamepad map, external PNG material, and a two-mesh GLB with embedded textures.
- `prefabs/marble.prefab.json`: reusable marble template. Eight expanded instances retain stable prefab metadata and explicit slot overrides. Dynamic bodies sit below nonphysical anchors; physics converts between their local poses and world space.
- `assets/`: content-addressed original PNG, GLB and WAV. The GLB demonstrates shared images with independent primitive materials and sampler modes. The spatial C-major delivery chime is synthesized locally; no network services or third-party art are needed.
- `tests/*.scenario.json`: native project scenarios for a successful launch, analog aim limits, idle animation, and a complete six-delivery keyboard tape with a partial-run save boundary. The Focus scenarios cover active/expiry boundaries, cooldown rejection, held-input rearm, mapped pause, off-center deliveries, gamepad input and exact saves. The interactive panel scenario saves halfway through opening during recharge, checks modal input blocking through the closing animation, and checks the return to ready. Rust tests additionally check held-input behavior, physics checkpoint continuation, and canonical prefab expansion metadata/children. `engine verify` replays the complete declared suite in native and Wasm. The older `tools/check_conformance.mjs` remains a focused three-case comparison with a mid-flight save.
- `tools/generate_content.py` (Python 3.11+): deterministic scene, prefab and scenario authoring plus WAV synthesis. It copies the original renderer texture fixtures from the SDK's `assets/` directory. Running it replaces this example's authored content, so preserve any edits first.

The pool contains eight physical marbles and is reused in stable slot order. Scoring uses the marble's world position crossing a delivery plane; the three target bases are visual guides, not sensor geometry. This is a deliberately small complete ruleset that keeps physics, rendering, input mapping, assets, persistence and UI supplied by the engine.

To export a static playable build after building:

```sh
cargo run -p engine_cli -- export \
  --project examples/workshop-game \
  --scene scenes/main.scene.json \
  --output exports/kinetic-workshop
```

Serve the generated directory over HTTP and open its `index.html` URL. The output path is relative to the shell's working directory, so the command above writes to the engine repository's `exports/kinetic-workshop`. It includes the selected scene, reachable assets and that project's compiled runtime. Browser save slots stay local to the browser, separately from authored project files.

For direct game-crate tests, which do not need the project server:

```sh
cargo test --manifest-path examples/workshop-game/Cargo.toml -p game
```

The project build tool supplies `ENGINE_PROJECT_BUILD_ID` for compatibility checks. Direct game-crate tests use an explicit local-test identity; their checkpoints are not compatible with a separately built application.
