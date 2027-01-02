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
| 1 | `format` | `cargo fmt --all -- --check` (on Windows, `node scripts/format-rust.mjs --check`) |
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
| Standard code PR | Also run `sdk-quality` (including lockfile sync), Rust core, CLI and heavy tests, `build-cli`, four conformance shards, the full SDK browser suite in two halves, and the action game plus changed games. The action game's export also runs briefly on software WebGPU, which the other browser checks do not use. Renderer changes stay in this tier. |
| PR touching simulation crates or their fixtures, vendored Rapier, Parry or mold-runtime, simulation manifests, root Cargo files, toolchain, replay runner, Node helper or expected data | Add `determinism-arm` on `ubuntu-24.04-arm`. Unrelated web, renderer and documentation changes leave it off. |
| PR touching `crates/engine_cli*/**`, `scripts/**`, `.github/**`, `.config/**`, root `Cargo.*` or `rust-toolchain.toml` | Add the advisory Windows CLI tests. |
| PR touching `web/**`, `crates/engine_web/**`, `scripts/browser/**` or `.github/**` | Add the generated project, campaign and Lab browser checks. Build Lab even if its game tests were not selected. |
| Push to `main`, nightly cron (`0 7 * * *` UTC), `workflow_dispatch` or PR labeled `full-ci` | Run every suite and all six games (action, workshop, tactics, Lab, Neon Swarm and Sky Citadel). |

Add the **`full-ci`** label to any pull request whenever you want the complete
6-game and full browser matrix to run before merging. Use it for a risky
renderer change: otherwise the campaign and Lab browser checks first see that
change on `main`, so look at the `main` run after merging.

The classifier checks both paths of a rename. Moving code into `docs/` still
runs code checks. Changes to the playtest runner, project bridge, scenario
runner, Studio replay module or replay conformance script also select Sky Citadel
to verify the game's native and Wasm runtimes. Both CI browser tiers exercise
recovery across IndexedDB connections and [Studio replay and regression review](playtest-recording.md).

### Cross-platform determinism replays

The `engine_runtime` example `determinism_replays` runs eight recorded input
tapes with seed 42. They cover scripted gameplay, 3D and 2D physics, skeletal
animation, 2D and 3D navigation, particles and a mixed scene. Each exercises
changing state and checks continuation from a fresh world restored at tick 12.
Each backend checks the full `Engine::state_hash()` at ticks 0, 12 and 24 against
the same file, `crates/engine_runtime/examples/support/determinism_expected.json`.
Entity, component, resource and world digests help locate changes. Selected
leaf values preserve exact float bits. The recorded toolchain and schema
version describe the file and do not enter the simulation comparison.

| Workflow row | Replay coverage |
| --- | --- |
| Engine verification, `sdk-tests-core` | Linux x86-64 native |
| Engine verification, `sdk-browser (rest)` | `wasm32-unknown-unknown` under Node |
| Engine verification, `determinism-arm` | Linux ARM64 native on selected PRs and every full run, including the unknown-diff fallback |
| Desktop exports, `native-package` | Windows x86-64 and macOS ARM64 native on `main`, nightly and PRs that already select packaging |

A passing comparison covers those inputs and sampled states on the rows
that ran. Physical phones, browser Wasm engines, pixels and audio output are
outside this check. Existing conformance suites retain their own fixtures
and assertions. Replay comparisons are required, including on Windows.

Use `py -3` in place of `python3` on Windows. The self-test needs only Python.
The runner uses locked Cargo builds in the configured target directory: dev
for native and `wasm-release`, the profile of exported games, for Wasm. Cargo
arguments after `--` replace the default `-p engine_runtime`. CI passes the
packages the job has already built so they are not compiled again. For Wasm, use the pinned Rust target, Node
and wasm-bindgen 0.2.129 in `.tools/bin` or point `WASM_BINDGEN` at it.

```sh
python3 scripts/verify/check-determinism-replays.py --self-test
python3 scripts/verify/check-determinism-replays.py --native
python3 scripts/verify/check-determinism-replays.py --wasm
python3 scripts/verify/check-determinism-replays.py --native --wasm
python3 scripts/verify/check-determinism-replays.py --compare A.json B.json
```

Download the matching revision's reports from the `determinism-linux-x86_64`,
`sdk-evidence-rest`, ARM or desktop artifacts. Each backend writes `test-results/determinism-replays/native.json`
or `wasm.json` with ticks 0 through 24, even on a reference mismatch. A build
failure leaves an error report without a complete trace. Pass two complete
reports to `--compare` to find the earliest differing tick across all replays,
including drift that disappears before the next sample. The self-test
perturbs one bit at tick 5 to test this case offline.

**Update only for an intentional, reviewed change to simulation or fixtures.**
Inspect the first difference and explain the changed state in the PR. Run
`python3 scripts/verify/check-determinism-replays.py --update` once on a single
native host, review the JSON diff, then verify the same file on every target.
The update is atomic and refused when `CI` is set or `--wasm` is selected.
If the change adds or removes entities, components or resources in a replay,
the update stops and names the first one. Add `--allow-roster-change` once
you have confirmed that the change is intended.
Fix a platform-specific difference at its source. Never record a separate
answer for that platform.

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
They check both the selected dev build and the retained release export.
Two more runners each restore that fixture once. One checks animation then
audio. The other checks navigation then debugger capture. Each second check runs
even if the first fails, provided the fixture passed verification and the run
was not cancelled. A failed shard leaves siblings running. Look for per-shard
evidence even on failure.
`python3 scripts/tests/test_ci_scope.py` checks the matrices against the
runners' JSON manifests. The conformance matrix covers `features`, `physics`,
`core-assets` (motion and retarget) and `physics2d`.

Run `python3 scripts/verify/check-project-workflow.py` end to end. Later edits,
stale builds, recovery, old checkpoints and the cold dev watcher depend on
earlier steps in the same project.

### Timing estimates and capacity

Replays add one job, `determinism-arm`, which uses no compile archive. The other
rows run them after their own builds. The ARM and desktop figures come from one
hosted run of PR #476. The `sdk-tests-core` and `sdk-browser (rest)` figures are
**estimates**. The Wasm replay compiles more crates until a `main` run has saved
them in that job's archive.

| Row | Replay time in minutes |
| --- | --- |
| `determinism-arm`, whole job | 2.2, in parallel with the other jobs |
| `native-package`, Windows and macOS | 3.5–4.3 each |
| `sdk-tests-core` | under 1 |
| `sdk-browser (rest)` | 2–5, less once the archive holds the build |

The desktop workflow's PR paths are unchanged, so a PR that only touches
simulation crates gets Linux x86-64, Linux ARM64 and Wasm replays. Windows and
macOS replays then run on `main` and nightly. Selecting them on every such PR
would also start the shared web build and both packages. To check them before
merging, run the Desktop game exports workflow on the branch.

The PR target is about 15 minutes. Historical medians in minutes came from
different runs. The end-to-end median can be below a job median because
only some PRs run the heavy suites.

| Original workflow or job | PR | Main push |
| --- | ---: | ---: |
| Engine verification wall time | 34.5 | 61.4 |
| Lab browser | 42.0 | 40.0 |
| Action game | 24.4 | 26.2 |
| Generated project | 23.0 | 30.5 |
| Action browser | 22.1 | 30.7 |
| Combined core, physics and assets conformance | ~17 | ~17 |

Add classification and summary to the **longest selected path**. Count a
shared predecessor once on each path. A job costs its queue, setup, downloads,
work and uploads. For a matrix, take the last finishing row across all waves.
The Windows advisory job also holds up the summary.

The following **illustrative scenario** tests sensitivity to those costs.
All splits and overheads are assumptions, pending hosted step timings.
Allow 3.5 minutes for the shared CLI including its upload, 1 for setup in
the old jobs and 2 per new row (1 setup, 0.5 queue, 0.5 transfers). Assume
a 6-minute release build, 8-minute game test plus 2 for cold Cargo work,
and 1 per export. Values below are PR / push minutes after classification.

- **Action game** starts after the CLI and release. The remaining original
  downstream work is 24.4 or 26.2 minus (1 + 6 + 8 + 1), or 8.4 / 10.2.
  The split costs `3.5 + (2 + 6) + max(2 + 8 + 2, 2 + 1 + downstream)`,
  or **23.5 / 24.7**. A slower cold test adds time once it dominates export.
- **Campaign** shares the same release. Suppose dev takes 4 / 12 and the
  separate export takes 1. Of the old 22.1 / 30.7, that leaves 10.1 / 10.7
  after setup, release, dev and export. Assign 6 to the two world surfaces
  and 4.1 / 4.7 to the auxiliary checks. With even splits and four slots,
  `3.5 + (2 + 6) + (2 + dev + 1) + 2 + max(6/2, extras/2)` gives
  **23.5 / 31.5**. Pairing the four checks saves two setups and downloads
  at the same two-runner cap. With only two slots for all four browser rows,
  add another setup, queue and transfer plus the shorter pair's work.
- **Lab** with six slots and equal scene costs takes
  `3.5 + (2 + 6) + 2 + (old - 1 - 6)/6`, or **19.3 / 19.0**.
  With three slots, two waves cost **27.2 / 26.5**. A skewed scene can
  dominate. If Lab game tests are selected, also take the maximum with
  the separate test and export branches after Lab release.
- **Generated project** overlaps only the isolated SDK build with tests
  and inspection after cold publication. It must join before source edits.
  Assuming 2 minutes of net overlap and 0.5 queue, `3.5 + old - 2 + 0.5`
  gives **25.0 / 32.5**. Cold dev, recovery and checkpoint proofs stay serial.
- **Conformance** starts without the CLI. An even split of the old combined
  job across three rows plus 2 duplicated compile minutes per row gives
  `2 + (17 - 1)/3 + 2`, about **9.3**. Take the maximum with the separate
  features row. Cold native and Wasm compiles can erase that benefit.

Docs-only PRs wait for lint. Standard code PRs take the maximum of the
SDK and Rust jobs, CLI plus SDK browser, action game and any other
selected games (including Sky Citadel on replay changes). Heavy PRs add
the project, campaign and Lab paths. Full CI,
main pushes, schedules and manual runs include all six games. In this
scenario the modeled paths alone reach 23.5 minutes for standard PRs,
25 for heavy or full PRs and 32.5 for pushes, before classification,
summary, extra queue waves or slower unmodeled jobs. Use the same full
graph with actual cache and queue costs for scheduled and manual runs.
Desktop takes web build plus the slower of macOS and Windows. Mobile takes
the slower of iOS and Android. Those separate workflows can compete for
slots. Check runner queues, shard skew, artifact sizes and cold compiles
before inferring any speedup or claiming the target.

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
- **Performance** ([`.github/workflows/performance.yml`](../../.github/workflows/performance.yml)):
  runs `scripts/verify/check-perf-smoke.py` in release mode nightly, on manual
  runs, and on PRs that change the workflow or the script. Other PRs do not run
  it, so run the script yourself after changing a hot path. It is not part of
  `verification-summary`.
- **Mobile game exports** ([`.github/workflows/mobile.yml`](../../.github/workflows/mobile.yml)):
  Exports on PRs touching mobile, desktop, render, web, CLI/export, or workflow
  files, and unconditionally on `push` to `main`, nightly schedule
  (`0 7 * * *`), and `workflow_dispatch`.

## Shared CI building blocks

### Local composite actions

All three workflows share three repository-local composite actions so tool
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
- **`.github/actions/save-compile-cache`** (`.github/actions/save-compile-cache/action.yml`):
  The last step of each job that owns a compile cache archive.

### Cache budget

The 10 GB repository budget uses planning targets. These are estimates,
and individual keys have no enforced cap.

| Allocation | GB |
| --- | ---: |
| Cargo downloads, three operating systems at 0.4 each | 1.2 |
| npm downloads, three operating systems at 0.15 each | 0.45 |
| Playwright Chromium on Linux | 0.35 |
| Pinned nextest, wasm-bindgen and cargo-deny | 0.1 |
| Compiled crates, in the sccache archives listed below | 7.5 |
| Rotation headroom | 0.4 |
| **Total** | **10.0** |

Only successful setup steps on pushes to `main` save shared archives.
Other events restore them. Cargo restores downloads and
recreates unpacked sources. The one-day CLI and publication artifacts
travel within a run, outside the cache budget, and exclude Cargo targets.

Compiled crates live in a few sccache archives. Each has one owner, which
saves it at most once a day from a `main` push, nightly run or manual run.
Pull requests only read, so they cannot evict the archives from `main`. Jobs
that compile many of the same crates set `cache-group` to the owner's job ID.

| Archive owner | MB | Also read by |
| --- | ---: | --- |
| `sdk-tests-cli` | 442 | `build-cli`, `sdk-quality`, `sdk-tests-core`, `android-dev-apk` |
| `sdk-tests-heavy` | 260 | physics conformance |
| `sdk-browser` | 668 | core asset and feature conformance, desktop `build-web` |
| `project-workflow` | 1,471 | |
| `action-release` | 641 | other `games-other` games, 2D physics conformance |
| `games` | 371 | |
| `games-other-neon-swarm` | 633 | |
| `games-other-sky-citadel` | 494 | |
| `lab-release` | 597 | `games-lab` |
| `action-fixture` | 622 | |
| `sdk-tests-cli-windows` | 456 | Windows `native-package` |
| `native-package` (macOS) | 774 | `ios-simulator` |

An owner saves only the crates it just compiled or reused, so archives do not
grow from day to day. Two days of archives do not fit in the budget. After each
`main` run, [`cache-cleanup.yml`](../../.github/workflows/cache-cleanup.yml) runs
`scripts/prune-compile-caches.py`, which keeps the newest archive of each owner
and deletes the ones it replaces. Otherwise GitHub evicts whatever was used least
recently, which can be an archive that is still needed. Do not set a tight `SCCACHE_CACHE_SIZE`: when a job needs
more than the limit, each new crate evicts one it needs later and nothing is
reused. With a 500 MB limit, the release builds reused no crates at all.

### `cargo-nextest` configuration

The platform host tests share 1,000 seeded device schedules in one process.
CI and the fast check run `engine_platform_host` with `cargo test --tests` so
five independent assertions can inspect the same reports. Each navigation
fixture runs its independent continuation cases as separate tests.

For the remaining crates, the Linux Rust test jobs and Windows CLI run
`cargo nextest run --profile ci --tests` using `.config/nextest.toml`.
Linux falls back to `cargo test --tests` if nextest is unavailable. Windows
requires the SHA-256-verified 0.9.154 archive even on cache hits and fails
if setup or the version check fails. Each job also
runs `cargo test --doc` for the same packages. The `[profile.ci]` settings include

- `retries = 1` for transient runner hiccups
- `fail-fast = false` so a single failure reports all broken tests in the shard
- `slow-timeout = { period = "60s", terminate-after = 3 }` to bound hung tests
- `status-level = "fail"` to keep CI logs concise

After nextest, `scripts/ci-nextest-report.py` reads
`target/nextest/ci/junit.xml` even on failure. Look for **Flaky on retry**
and the test names in the summary. A missing or invalid report leaves
flaky tests unknown. Cargo fallback has no nextest retries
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

  # Browser checks for every code PR, main and nightly, after building the
  # CLI and web bindings
  node scripts/browser/run-suite.mjs --tier full \
    --backend webgl --software --jobs 2 --output-dir test-results

  # One of the two halves CI runs side by side: long or rest
  node scripts/browser/run-suite.mjs --tier full \
    --backend webgl --software --jobs 2 --output-dir test-results --shard long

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
  Web/JS formatting. On Windows use `node scripts/format-rust.mjs` for Rust-only
  fixes, because `cargo fmt --all` exceeds the command line limit.
- **Need full CI coverage on a PR:**
  Apply the `full-ci` label on the GitHub PR to run the full 6-game and heavy
  browser matrix before merge.
