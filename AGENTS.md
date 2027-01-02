# Working on Kiln

Kiln is a deterministic, safe-Rust 2D & 3D game engine for native desktop (Metal/DX12/Vulkan), browser (WebGPU/WebGL2), and Android/iOS. Its core value proposition is one verifiable closed loop: **bit-exact `1T == NT == Wasm` determinism → headless bot playtesting → exact failing input tapes → Studio replay & causal `why` writer tracing → exported regression tests**. Align every design, feature, and optimization with [`CONSTITUTION.md`](CONSTITUTION.md) and [`ARCHITECTURE.md`](ARCHITECTURE.md). *(Primary CLI: `kiln` + `kiln_*` MCP tools; legacy `engine` / `engine_*` aliases remain supported alongside `engine.toml` and `engine.*@1` schemas.)*

## Orient first

1. Check `git status --short` and your branch; preserve unrelated changes and start engine work on a short-lived branch from `main`.
2. **Repo layout:** read [`ARCHITECTURE.md`](ARCHITECTURE.md) (all 39 workspace crates, data flow, "Where to Look First") and [`docs/architecture.json`](docs/architecture.json).
3. **Scoped guides:** read [`crates/engine_cli/AGENTS.md`](crates/engine_cli/AGENTS.md) for CLI/MCP/HTTP/transactions and [`web/AGENTS.md`](web/AGENTS.md) for Kiln Studio/browser player.
4. **Game authoring, testing & contracts:** use [`docs/guides/agent-quickstart.md`](docs/guides/agent-quickstart.md), [`docs/guides/testing-and-ci.md`](docs/guides/testing-and-ci.md), [`docs/architecture/engine-contracts.md`](docs/architecture/engine-contracts.md), and [`docs/README.md`](docs/README.md). Read only the guide for the subsystem you touch.

## Core agent loop

CLI (`kiln`), MCP (`kiln mcp`), HTTP (`kiln serve`), and Kiln Studio share one Rust `Project` service and live component registry:

- **Zero-compile games:** `kiln new ../my-game --scripted` (or [`examples/scripted-arcade`](examples/scripted-arcade/README.md)) uses `runtime = "scripted"` so `feedback`, `test`, `see`, `playtest`, `why`, and `play` run in-process with zero `cargo build`.
- **Zero-compile inspect:** `kiln context --compact`, `kiln health --compact`, `kiln schema --component KIND`, `kiln find`, `kiln scene-tree`, `kiln inspect SCENE --source-only --summary`, `kiln doctor --compact`.
- **Visual, feel & causal feedback:**
  - `kiln see --project ROOT --tick N --software --compact` — 2D/3D framing boxes, HUD overlap warnings, `image_health` 4×4 grid & PNG capture (automatic software `wgpu` fallback).
  - `kiln playtest --project ROOT --runs N --max-ticks T --policy compare --compact` — parallel deterministic bot telemetry (pacing, reachability, entropy, skill spread).
  - `kiln discover --project ROOT --kind action` lists controls. `kiln branch --project ROOT --scenario FILE --at N --try ACTION --try idle --compact` compares moves after N inputs. Add `--replay ACTION` for a verified scenario.
  - `kiln why --project ROOT --scenario FILE --pointer /path --compact` — retroactive causal chain explaining why any snapshot pointer holds its value at tick `T`.
  - `kiln feedback` (`--batch` + `"compact_passing":true`), `kiln scene-diff`, `kiln image-diff`, `kiln script-check`.
- **MCP:** `kiln mcp --project ROOT --web ABS_WEB_DIR` lists the 19-tool Core surface (`<12 KiB`, full `kiln_discover`) by default; pass `--all-tools` (70+ compact tools, `<30 KiB`) or `--full-schemas`. Every `kiln_*` and `engine_*` tool is directly callable via `tools/call`.
- **CLI ergonomics:** pass `--compact` / `--compact-json` for single-line JSON and `--request -` or `--request-json '{...}'` instead of temp files. Validation errors report all missing/unknown/invalid fields together with a copy-paste `working_example`.

## Guarded editing rules

- **Single-field edits:** `kiln set --project ROOT [--scene PATH] --entity UUID_OR_LABEL --component KIND [--pointer /field] --value JSON [--dry-run] --compact` (MCP `kiln_set`).
- **Multi-operation edits:** inspect source scenes or `kiln query`, preflight with `kiln apply --dry-run`, then commit via `kiln apply` or multi-scene `kiln transact`. Use stable entity UUIDs, never labels or ECS indices.
- **Guards & retries:** preserve the observed `document_revision`, `validation_catalog`, and complete read set. Reuse `request_id` + payload only on uncertain retries; after a confirmed conflict, re-inspect and reconsider rather than blindly replacing guards.
- **Layer hygiene:** keep generic mechanisms in the lowest engine crate, game rules in standalone game crates, and `game_arena` out of production graphs ([`docs/architecture/arena-isolation.md`](docs/architecture/arena-isolation.md)). Never hand-edit generated `target/`, `web/pkg/`, `.engine/builds/`, or exports; rebuild CLI and Wasm together (`./scripts/build-web.sh`) when simulation/schemas/checkpoints change.

## Hard invariants

- **Bit-exact determinism (`native == wasm32`):** use `libm` and `glam` (`scalar-math` + `libm`), never platform transcendentals. Exact checkpoints bind to `identities.simulation` ([`docs/architecture/build-identities.md`](docs/architecture/build-identities.md)); durable progress uses versioned migrations ([`docs/architecture/progress-saves.md`](docs/architecture/progress-saves.md)).
- **Single worker pool:** use `engine_parallel` (`engine_model::parallel` / `engine_assets::parallel`) with deterministic registration-order commits and automatic `wasm32` fallback. Zero external threadpool or networking crates.
- **Strict `#![forbid(unsafe_code)]`:** enforced across all simulation, model, asset, physics, render, and runtime crates; `unsafe` is quarantined to 5 allowlisted crates (`engine_parallel`, `engine_desktop`, `engine_ios_scene`, `engine_cli`, and `engine_android` only for its C ABI macro).
- **Read-only presentation & strict layers:** `engine_render` and hosts never mutate simulation state; crate edges follow [`docs/architecture.json`](docs/architecture.json) without widening allowlists casually.

## Gameplay and verification

For gameplay changes, follow [Article IX](CONSTITUTION.md#article-ix--verifiable-gameplay-and-continuous-correctness). Name the rule and when it applies. For a regression, preserve the failing inputs, replay them against the fix, and run the declared suite. If a search exposed the bug, repeat it with the same bounds.

For player-facing changes, follow [Article X](CONSTITUTION.md#article-x--verify-what-players-see) and the [visual verification guide](docs/guides/visual-verification.md). Check real game frames and HUD at the affected inputs. Inspect the original, candidate and relevant neighboring frames before approving a repair. Record what you saw and the tested backend. Preserve existing baselines unless their replacement is explicitly intended.

Run the smallest focused crate/test target first (`--test it -- module_name::` for `tests/it.rs` suites; pass `-- --test-threads=4` for `engine_render --features native` GPU tests on macOS Metal to avoid simultaneous device contention), then run the one-command local fast pre-PR gate before committing ([testing & CI guide](docs/guides/testing-and-ci.md)):

```sh
# One-command pre-PR fast gate (fmt, parallel policy checks, example lockfiles, clippy, nextest/tests, parallel host suite):
python3 scripts/check-fast.py --changed

# Or run full workspace verification (same checks CI runs on main / `full-ci` label):
python3 scripts/check-fast.py
python3 scripts/sync-example-lockfiles.py --check   # use --sync if root Cargo.lock changed
npm run format:check
```

| Area changed | Additional required check |
| --- | --- |
| Simulation, schemas, or checkpoints | Matching native/Wasm builds, `full_stack_determinism`, and exact state/save parity |
| CLI, MCP, HTTP, or transactions | Failure-path tests (stale revision, retry dedupe, recovery) + `check-doc-examples.py --kiln` |
| Renderer, shaders, or Studio UI | `engine_render` tests both with (`-- --test-threads=4`) and without `--features native`, `wasm32` Clippy, `npm run format:check`, `npm run test:host`, and `node scripts/browser/run-suite.mjs --tier fast` |
| Native desktop or mobile hosts | Target-feature Clippy (`engine_desktop --features native` and `--no-default-features`) and real OS execution |
| Parallel passes or hot paths | Sequential-vs-parallel bit-exact parity tests, `0` Trusted barriers in `FeaturesPlugin`, and `--release` benchmarks (`flagship_fullstack_bench`, `flagship_gpu_bench`) |
| Root `Cargo.lock` or workspace deps | `python3 scripts/sync-example-lockfiles.py --sync` so all 8 standalone `examples/*/Cargo.lock` files stay `--locked` |

## Build & artifact hygiene

- Plain `cargo test --workspace` compiles every example and consumes tens of GB — prefer `--lib --bins --tests` locally and reuse warm project caches (`--profile dev --native-only` for fast native iteration).
- Put scratch requests in `.engine/scratch/`, project reports in `.engine/evidence/`, and repo acceptance outputs in ignored `test-results/`. Keep evidence under the 8 GiB budget (`python3 scripts/clean-test-artifacts.py --check`; see [`docs/guides/build-storage.md`](docs/guides/build-storage.md)).
- Never claim a lower verification tier proves a higher one (e.g., native CPU tests do not prove GPU pixels, audio output, or browser behavior). Keep stdout reserved for JSON/JSON-RPC and check `result.passed`, not just transport `ok`.
