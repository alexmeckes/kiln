# Testing and CI workflow

Kiln pairs a one-command local fast pre-PR loop with a **Two-Tier CI** pipeline
that selects verification by changed paths. Pushes to `main` and nightly runs
verify every example game, browser suite and desktop/mobile export target.
The `full-ci` label expands Engine verification. Desktop and mobile keep
their own path filters.

For game-level verification (`engine verify`), see
[Verify a game from source to its target player](game-verification.md). For
subsystem-specific entrypoints, see the [scripts reference](../../scripts/README.md)
and the [code map](../../ARCHITECTURE.md).

## Local fast pre-PR loop

Run the one-command local fast gate from the repository root before opening or
updating a pull request:

```sh
# Full local fast gate (mirrors Kiln's fast PR CI tier)
python3 scripts/check-fast.py

# Fast edit loop: scope Clippy and Rust tests to crates modified vs origin/main
python3 scripts/check-fast.py --changed

# Inspect stages or preview resolved commands without executing them
python3 scripts/check-fast.py --list
python3 scripts/check-fast.py --dry-run

# Run a subset of stages (e.g. ~2s static gates only)
python3 scripts/check-fast.py --only format,policy,lockfiles
python3 scripts/check-fast.py --skip-rust    # skip clippy + rust-tests
python3 scripts/check-fast.py --skip-host    # skip npm run test:host
```

`scripts/check-fast.py` executes six timed stages in canonical order and prints
a summary table of per-stage status and elapsed time:

| # | Stage | What it runs |
| --- | --- | --- |
| 1 | `format` | `cargo fmt --all -- --check` |
| 2 | `policy` | Runs `scripts/check-unsafe-policy.py`, `scripts/check-determinism-math.py`, `scripts/check-architecture.py`, `scripts/check-docs.py`, and `scripts/check-home-paths.py` (no absolute home paths in tracked files) in parallel |
| 3 | `lockfiles` | Runs `python3 scripts/sync-example-lockfiles.py --check` when present, otherwise runs `cargo metadata --format-version 1 --locked` across every `examples/*/Cargo.toml` with a `Cargo.lock` |
| 4 | `clippy` | `cargo clippy --workspace --all-targets --locked -- -D warnings` plus `cargo clippy -p engine_web --target wasm32-unknown-unknown --features webgl --locked -- -D warnings` (or `-p <crates>` when `--changed` detects only modified crates) |
| 5 | `rust-tests` | Uses `cargo nextest run --tests --locked` when `cargo-nextest` is installed (on `PATH` or in `.tools/bin`), otherwise `cargo test --tests --locked`. Platform host tests always use Cargo to share fixtures. Both paths run library, binary and integration tests without linking unrelated examples, then `cargo test --doc --locked` for library doctests. `--changed` scopes these steps to modified crates |
| 6 | `host-tests` | `npm run test:host` (parallel Node host/editor harnesses via `scripts/check-host.mjs`) |

### Common local helpers

- **Parallel Node host suite:** `npm run test:host` executes `scripts/check-host.mjs`
  across a bounded worker pool with buffered output and a timing summary. Use
  `node scripts/check-host.mjs --filter <substr>` to run targeted host checks,
  `--jobs N` to adjust concurrency, or `--serial` for strict sequential debugging.
- **Standalone example lockfiles:** Whenever root `Cargo.lock` or workspace
  dependencies change, verify or refresh all standalone `examples/*/Cargo.lock`
  files in one command:
  ```sh
  python3 scripts/sync-example-lockfiles.py --check
  python3 scripts/sync-example-lockfiles.py --sync
  ```
- **Formatting across Rust and JS/Web:** `npm run format:check` checks both
  `cargo fmt --all -- --check` and Prettier across `web/` and `scripts/**/*.mjs`;
  `npm run format` applies fixes in place.
- **Documentation and architecture self-tests:**
  ```sh
  python3 scripts/check-docs.py && python3 scripts/check-docs.py --self-test
  python3 scripts/check-architecture.py && python3 scripts/check-architecture.py --self-test
  ```

### Scripted game tests

`kiln test --project examples/scripted-arcade` runs the scenarios listed in
`engine.toml`. A change to the manifest, scenario bytes or scene during the
run invalidates the result. Run the tests again against the saved project.
Scripted games reject `--rust-only` and `--rust-target` with
`scripted_rust_tests_unsupported` because there is no Rust test target to run.

## Two-Tier CI architecture

Kiln's primary workflow ([`.github/workflows/ci.yml`](../../.github/workflows/ci.yml))
classifies every run in its lightweight `changes` job before scheduling build,
test, browser, and game jobs:

| Trigger / scope | Checks |
| --- | --- |
| Docs-only PR (`docs/**`, root Markdown or an example README) | `sdk-lint` runs architecture, handbook, documentation, summary and home-path checks without Rust setup. |
| Standard code PR | Also run `sdk-quality` (including lockfile sync), Rust core, CLI and heavy tests, advisory Windows CLI, `build-cli`, four conformance shards, filtered `sdk-browser`, and the action game plus changed games. |
| PR touching `web/**`, `crates/engine_web/**`, `crates/engine_render/**`, `scripts/browser/**` or `.github/**` | Add the full SDK browser suite, generated project, campaign and Lab browser checks. Build Lab even if its game tests were not selected. |
| Push to `main`, nightly cron (`0 7 * * *` UTC), `workflow_dispatch` or PR labeled `full-ci` | Run every suite and all six games (action, workshop, tactics, Lab, Neon Swarm and Sky Citadel). |

Add the **`full-ci`** label to any pull request whenever you want the complete
6-game and full browser matrix to run before merging.

The classifier checks both paths of a rename. Moving code into `docs/` still
runs code checks. Changes to the playtest runner, project bridge, scenario
runner, Studio replay module or replay conformance script also select Sky Citadel
to verify the game's native and Wasm runtimes. Both CI browser tiers exercise
recovery across IndexedDB connections and [Studio replay and regression review](playtest-recording.md).

### Reproduce a shard

On Linux, prepare the pinned toolchain and wasm-bindgen, run `npm ci` and
`npx playwright install --with-deps chromium`, then build the shared CLI.
Use fresh output directories for each run.

```sh
cargo build -p engine_cli --bin engine --locked
ln -f target/debug/engine target/debug/kiln
python3 scripts/verify/check-ci-game.py --game engine-lab --shard build
node scripts/browser/check-lab-browser.mjs --list-shards
node scripts/browser/check-lab-browser.mjs --project examples/engine-lab \
  --output test-results/lab-browser --backend webgl --software --shard movement

python3 scripts/verify/check-ci-game.py --game action-game --shard build
target/debug/engine build --project examples/action-game --profile dev
target/debug/engine export --project examples/action-game --scene scenes/hub.scene.json --output test-results/player
node scripts/browser/check-world-browser.mjs --list-shards
node scripts/browser/check-world-browser.mjs --project examples/action-game \
  --export test-results/player --output test-results/world-browser --backend webgl --software --shard studio
```

Omit `--shard` to run the full script. The game runner accepts `build`, `test`
and `export`. Run the latter two against a fresh release selection. The action
game and Lab publish release fixtures independently. Each test and export
gets its own checkout. The other four games run all three phases on one
runner to reuse Cargo intermediates. Export precedes player measurements,
game-specific conformance, audio, replay and capture. One-day tar artifacts
preserve the executable, hidden status files and published builds. Consumers
check the source, payloads and selection before using them.

Each Lab scene has a private browser context. The six shards are `physics`,
`animation`, `movement`, `characters`, `locomotion` and `collision`. Campaign
shards `studio` and `player` each keep a complete lifecycle and save sequence.
They check both the selected dev build and the retained release export. After
that fixture succeeds, animation, navigation, audio and debugger capture each
run once on separate runners, at most two of these four at once. A failed
shard leaves siblings running. Look for per-shard evidence even on failure.
`python3 scripts/tests/test_ci_scope.py` checks the matrices against the
runners' JSON manifests. The conformance matrix covers `features`, `physics`,
`core-assets` (motion and retarget) and `physics2d`.

Run `python3 scripts/verify/check-project-workflow.py` end to end. Later edits,
stale builds, recovery, old checkpoints and the cold dev watcher depend on
earlier steps in the same project.

### Timing estimates and capacity

The design goal is about 15 minutes for PR verification. These estimates
use the previous hosted medians. They are not measurements of this workflow.

- Lab previously took about 42 minutes on PRs. With six available slots the
  even split is 30 / 6 = 5 minutes. Add 3?4 for the shared CLI and 4.4 for
  the build to get 12.4?13.4 minutes before setup, transfer, queue and skew.
  Three slots need at least two waves, about 17.4?18.4 minutes before those
  costs. The push build alone previously took 12.5 minutes.
- For the action game, the old 18-minute step serialized build, test and
  export. The new path is 3?4 minutes for the CLI plus release build plus
  the longer of test or export with downstream checks, plus setup, uploads,
  downloads and queueing. For example, if the 18 split into 6 + 8 + 4 and
  consumers took 3, the estimate would be 3?4 + 6 + max(8, 4 + 3) = 17?18
  minutes before overhead. A cold test target can cost more. The campaign
  split alone would average 6.5 / 2 = 3.25 minutes per surface on a PR.
- An ordinary code PR starts up to ten Linux jobs plus Windows CLI after
  classification. A full run can later have eight game rows, six Lab rows,
  two world rows and two other campaign rows competing with SDK and project
  work. Mobile and desktop can need another four runners, including two
  Macs. No new Mac jobs are used. Physics and platform host stay together
  at the previous 12?13 minutes to limit contention.
- Confirm queue depth, cache hit rates, test recompilation, artifact size,
  browser skew and real wall times on hosted PRs. The 22?29 minute project
  sequence and the former 16-minute combined conformance step need hosted
  phase timings before predicting a new critical path.

Signal Run's development profile compiles `naga` at the SDK's optimization
level of 1. At level 0, recursive validation can exhaust the Wasm stack
during startup. The campaign checks listen for page exceptions before
navigation and bound the wait for readiness. If a check fails before the first
frame, inspect the page exception and confirm which build the test loaded.

### Queued runs and evidence

Each workflow uses the event and PR ref to supersede older revisions of the
same PR. Every other run gets its own run ID in the concurrency group, so a
new push cannot replace an older pending commit.

All three summaries show the SHA, job outcomes and local reproduction
commands on failure. The current attempt's Actions job pages supply failed
steps, matrix values, links and the five slowest jobs and steps. Engine
verification also reports the first check delay on attempt one and the age
of the last successful main push. Without API access, use the job table,
the individual matrix job summaries and logs. Timing data never decides
the result.

### Summary checks

Each workflow ends in one summary check that always reports on pull requests, as
well as on every other run. Read these three before merging; `main` does not
require them. Their exact names are:

| Summary check | Workflow |
| --- | --- |
| `verification-summary` | Engine verification |
| `desktop-exports-summary` | Desktop game exports |
| `mobile-exports-summary` | Mobile game exports |

[`scripts/check-ci-summary.py`](../../scripts/check-ci-summary.py) decides the
result. A summary fails if the `changes` job did not succeed or any needed job
failed or was cancelled, with one advisory exception described below. On a pull request a job may be skipped only when its
`if:` condition is false for the outputs of `changes`, such as code suites on a
docs-only change. Pushes, manual runs and the nightly schedule require every required job
to succeed. When you add a job or change its `if:`, update the rules in the
script; `scripts/tests/test_ci_scope.py` compares them with the workflows.

The Windows CLI job runs the same eleven packages and doctests on
`windows-2025` with `RUST_MIN_STACK=8388608`. While known Windows failures
are being resolved, `sdk-tests-cli-windows` fails visibly and the summary
labels it advisory. Only its failure is advisory. A missing result, cancellation
or unexplained skip still blocks the summary. Set `REQUIRE_WINDOWS_CLI = True`
in `scripts/check-ci-summary.py` to require success. No workflow or branch
protection change is needed for that switch.

### Path-filtered Desktop and Mobile workflows

Platform export workflows avoid burning macOS/Windows/Android/iOS runner
minutes on unrelated pull requests while staying unconditional on `main`. Both
start on every pull request; a short `changes` job matches the changed files
against the path list in the workflow and skips the export jobs when none match.

- **Desktop game exports** ([`.github/workflows/desktop.yml`](../../.github/workflows/desktop.yml)):
  Exports on PRs touching desktop, render, web, CLI/export, or workflow files,
  and unconditionally on `push` to `main`, nightly schedule (`0 7 * * *`), and
  `workflow_dispatch`. Builds `web/pkg` once on Ubuntu and shares the artifact
  with macOS and Windows jobs.
- **Mobile game exports** ([`.github/workflows/mobile.yml`](../../.github/workflows/mobile.yml)):
  Exports on PRs touching mobile, desktop, render, web, CLI/export, or workflow
  files, and unconditionally on `push` to `main`, nightly schedule
  (`0 7 * * *`), and `workflow_dispatch`.

## Shared CI building blocks

### Local composite actions

All three workflows share two repository-local composite actions so tool
versions, SHA-pinned third-party actions, and caches stay in one place:

- **`.github/actions/setup-rust`** (`.github/actions/setup-rust/action.yml`):
  Installs the pinned Rust toolchain (`rust-toolchain.toml`), restores the single
  shared OS-keyed Cargo downloads cache,
  configures `sccache` and the fast Linux `clang` + `lld` linker, runs
  `cargo fetch --locked`, and optionally provisions version-cached CLI tools
  (`with-nextest`, `with-wasm-bindgen`, `with-cargo-deny`, `with-node`).
- **`.github/actions/setup-web`** (`.github/actions/setup-web/action.yml`):
  Installs pinned Node 24, runs `npm ci`, and restores/installs cached
  Playwright Chromium (`~/.cache/ms-playwright`).

### Cache budget

Keep shared downloads, pinned tools, browser dependencies and compiler
entries within the repository's 10 GiB Actions cache budget. The measured
12.97 GB across 4,877 entries was already over budget. Keep shared saves
on main, restore them on PRs and reuse tool keys across lockfile changes.
Use the allocations documented in `setup-rust` and `setup-web` when
changing keys. Inspect aggregate usage and eviction before adding a new
cache. The one-day CLI and publication artifacts travel within a run and
exclude Cargo targets. They do not require per-PR cache writes.

### `cargo-nextest` configuration

The platform host tests share 1,000 seeded device schedules in one process.
CI and the fast check run `engine_platform_host` with `cargo test --tests` so
five independent assertions can inspect the same reports. Each navigation
fixture runs its independent continuation cases as separate tests.

For the remaining crates, the Linux Rust test jobs and Windows CLI run
`cargo nextest run --profile ci --tests` using `.config/nextest.toml` and fall
back to `cargo test --tests` if `cargo-nextest` is unavailable. Each job also
runs `cargo test --doc` for the same packages. The `[profile.ci]` settings include

- `retries = 1` for transient runner hiccups
- `fail-fast = false` so a single failure reports all broken tests in the shard
- `slow-timeout = { period = "60s", terminate-after = 3 }` to bound hung tests
- `status-level = "fail"` to keep CI logs concise

After nextest, `scripts/ci-nextest-report.py` reads
`target/nextest/ci/junit.xml` even on failure. Look for **Flaky on retry**
and the test names in the summary. Cargo fallback has no nextest retries
and is identified separately in the job summary.

Locally, installing `cargo-nextest` (on `PATH` or in `.tools/bin/cargo-nextest`)
automatically accelerates `python3 scripts/check-fast.py` without changing any
commands.

### Native visual checks

The CLI shard runs [visual verification](visual-verification.md) with
software Vulkan on Linux. Run the real image tests on a local adapter with
the command below. The tests use private copies of the scripted project.

```sh
cargo test --locked -p engine_cli --test it -- visual_verification:: --include-ignored --test-threads=1
```

To verify that gameplay alone cannot certify a frame, run the same target
with capture disabled. Keep both physics features for the shared integration
fixtures. Run the two Cargo configurations in sequence because the tests
launch the executables in `target/debug`.

```sh
cargo test --locked -p engine_cli --no-default-features --features full-cli,physics3d,physics2d,bundled-arena --test it -- visual_verification::
```

After building matching default CLI and web bindings, run
`node scripts/browser/check-studio-replay.mjs` for the Studio comparison
and approval workflow. This also restores a failure in Studio's WebGL2
preview, checks the live HUD text and captures the viewport while guarding
the state hash and save. To keep both screenshots, pass output paths in
`KILN_REVIEW_SCREENSHOT` and `KILN_WEBGL_SCREENSHOT`. Use an existing
directory under `test-results/`. Packaged player tests remain separate.

## Browser, verify, and conformance runners

### Shared-browser Playwright runner

Rather than cold-starting Chromium separately for each browser check, Kiln
provides a shared Playwright runner:

- **`scripts/browser/shared-runner.mjs`**: Starts a reusable Playwright Chromium
  browser server (`KILN_SHARED_BROWSER_WS`) and optional shared static HTTP
  server (`KILN_SHARED_STATIC_URL`). Individual browser scripts connect through
  `scripts/browser/browser-tools.mjs` using isolated `browser.newContext()`
  sessions and close only their context on teardown.
- **`scripts/browser/run-suite.mjs`**: Orchestrates tiered browser runs:
  ```sh
  # Local smoke checks
  node scripts/browser/run-suite.mjs --tier fast

  # Standard PR browser checks after building the CLI and web bindings
  node scripts/browser/run-suite.mjs --tier full \
    --filter ship-recovery,studio-replay,verify-player,ui-browser \
    --backend webgl --software --jobs 2 --output-dir test-results

  # Full SDK browser verification on main, nightly and full-ci runs
  node scripts/browser/run-suite.mjs --tier full \
    --backend webgl --software --jobs 2 --output-dir test-results

  # Filter or tune concurrency / backend
  node scripts/browser/run-suite.mjs --tier full --jobs 4 --backend webgl --filter audio
  ```
- **`scripts/verify/run-verify-suite.py`**: Runs Python verification scripts
  under `scripts/verify/` in parallel (`--tier fast|full`, `--jobs N`,
  `--filter <substr>`, `--list`) with buffered failure output and per-script
  timings.

With `--software`, the runner finishes the parallel checks before it runs
the particle stress test and the offline audio suite one at a time. This
keeps competing draws out of the audio test's 15-second render window.

### Consolidated conformance runners

To eliminate dozens of redundant Rust link steps across native and
`wasm32-unknown-unknown` targets, Kiln consolidates its feature and physics
conformance demos into two unified multi-dispatch runners (4 links total instead
of 32):

- **`conformance_runner`** (`crates/engine_features/examples/conformance_runner.rs`):
  Dispatches all 13 `engine_features` native/Wasm conformance demos via one
  native build and one `wasm-bindgen` build. Run the entire feature conformance
  suite in parallel with `node crates/engine_features/examples/verify_all_features.mjs`
  (or invoke any individual `crates/engine_features/examples/verify_*.mjs`
  wrapper, which reuses the shared runner binaries).
- **`physics_conformance_runner`** (`crates/engine_physics/examples/physics_conformance_runner.rs`):
  Dispatches all 3 `engine_physics` native/Wasm conformance demos via one native
  build and one `wasm-bindgen` build. Run all physics conformance checks with
  `node crates/engine_physics/examples/verify_all_physics.mjs` (or any
  individual `crates/engine_physics/examples/verify_*.mjs` wrapper).

## Troubleshooting quick reference

- **Stale `examples/*/Cargo.lock` failure in `lockfiles` or `sdk-quality`:**
  Run `python3 scripts/sync-example-lockfiles.py --sync` and commit the updated
  lockfiles alongside your `Cargo.toml`/`Cargo.lock` change.
- **Documentation link failure in `policy`:**
  Run `python3 scripts/check-docs.py` directly for file and line numbers. Use
  inline code spans (not Markdown links) when referencing files that are
  generated at build time or not yet present on the branch.
- **Formatting mismatch:**
  Run `cargo fmt --all` for Rust-only fixes or `npm run format` for Rust +
  Web/JS formatting.
- **Need full CI coverage on a PR:**
  Apply the `full-ci` label on the GitHub PR to run the full 6-game and heavy
  browser matrix before merge.
