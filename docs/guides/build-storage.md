# Build storage and retention

Rust libraries, test executables, incremental state and native/Wasm profiles are
rebuildable caches. Reports, authored fixtures, exports and saved games have a
different lifetime. Keep these separate rather than retaining every compiler
directory inside a permanent evidence run.

The October 11 audit found about 44 GiB in the checkout: 26.7 GiB of SDK Cargo
output and 16.7 GiB under evidence, including 14 GiB of compiler caches in two
completed projects. The sprite-culling proof itself used only 32 MiB. Subsequent
external cleanup removed the large caches before this task's deletion began;
this task separately removed 15 obsolete publications, about 1.1 GiB. Reports,
exports, saves, selected builds and authored files were retained.

## Ordinary development

Each example game is an independent Cargo workspace with its own lockfile.
After an SDK dependency or feature change, check that all examples still
resolve with the locked versions before starting a native or Wasm build:

```sh
for manifest in examples/*/Cargo.toml; do
  cargo metadata --locked --format-version 1 --manifest-path "$manifest" >/dev/null || exit 1
done
```

For a stale lockfile, run the same metadata command for that manifest without
`--locked`, inspect its lockfile diff, then repeat the locked check. With
dependencies already downloaded, add `--offline` to both commands.

- Engine-managed compilation defaults to two jobs, consistently across builds,
  tests and exports. Use `engine.toml` `[build].jobs` (1–64) to change the limit;
  caller `CARGO_BUILD_JOBS` does not invalidate a publication. Direct Cargo commands
  still need their own job limit. See [stable settings](../architecture/build-identities.md#stable-project-build-settings).
- Engine-managed Cargo children keep each project's final binaries and
  publications strictly isolated under `.engine/target` (`--target-dir`, with
  `CARGO_TARGET_DIR` removed) while sharing intermediate dependency crates
  (`deps/`, `build/`, `.fingerprint/`) in an SDK-scoped `build.build-dir`
  (`<sdk>/.engine-cache/build` when the SDK checkout is writable, falling back
  to the OS cache directory `$XDG_CACHE_HOME/kiln/build-cache/<sdk-hash>`,
  `~/Library/Caches/kiln/build-cache/<sdk-hash>`, or
  `%LOCALAPPDATA%\kiln\build-cache\<sdk-hash>`, and finally `.engine/target` if
  neither is writable). Sharing the SDK `build.build-dir` gives every game on
  the same SDK identical `OUT_DIR` and proc-macro paths so `serde_core`,
  proc-macros, and all `engine_*` crates are reused across projects instead of
  recompiled from scratch. Set `ENGINE_ISOLATED_BUILD_DIR=1` to keep a
  project's intermediates inside `.engine/target`. `CARGO_BUILD_BUILD_DIR` from
  a caller's shell is stripped and ignored for build identity. On Linux, host
  native builds auto-detect `mold` or `lld` on `PATH` when no custom linker or
  `RUSTFLAGS` are configured (opt out with `ENGINE_DISABLE_FAST_LINKER=1`).
  `RUSTC_WRAPPER` stays an identity input, so the wrapper must be the same in
  every shell that builds one project. `ENGINE_BUILD_JOBS=N` raises one
  command's Cargo jobs without changing identity (see
  [stable settings](../architecture/build-identities.md#stable-project-build-settings)).
- Keep one warm `.engine/target` per active game for final project binaries;
  shared intermediates live in `<sdk>/.engine-cache/build` (or the OS cache
  fallback) and are never removed by per-project `clean-build-artifacts.py`
  runs (delete `<sdk>/.engine-cache/build` offline to reset the shared cache).
  Dependency discovery keeps its small rustc version cache in
  `.engine/.rustc_info.json`. Use `engine verify --mode iteration` during edits
  and full verification at acceptance boundaries.
- Keep the SDK's `target` while actively developing; inspect its size at task
  completion. At 8 GiB, inventory generated directories and decide which are
  unused after Cargo, services and proof children stop. Prune only explicitly
  identified unused generated paths; retain the current CLI and reusable
  dependencies until acceptance finishes. Do not use `cargo clean` for this
  maintenance: profile cleanup removes active executables, and `--target` does
  not guarantee isolation from host artifacts. Record the paths and measured
  sizes before deletion, and verify the retained CLI afterward.
- Use `python3 scripts/inventory-sdk-target.py` for a read-only breakdown.
  Add `--details` for each candidate's path, size, newer source and Cargo
  dependency file. The script checks the exact output rule for SDK libraries,
  metadata and examples in the standard host and Wasm profiles. For debug
  and release host tests it also requires a matching Cargo test fingerprint,
  the expected Rust test entry point and a newer source in the same crate.
  The `fingerprint` field identifies the marker. The inventory skips CLI and
  other program binaries, ambiguous targets, linked files, directories
  marked with `.keep`, mobile targets and unknown inputs. A newer source
  indicates a possible rebuild. Review current use and any retained baselines
  separately. Logical sizes can include shared disk blocks. This command
  never removes files.
- Add `--include-example-twins --details` to look for a second copy of an
  outdated example, such as `examples/world_preload-<hash>` alongside
  `examples/world_preload`. Cargo can list changed dependencies only in the
  named output's rule. The optional scan requires both rules to identify the
  same example, a unique matching Cargo fingerprint and identical SHA-256
  digests. It skips ambiguous pairs and files over 512 MiB. The
  `example_twins` subtotal is included in the overall count. Inspect
  `sibling_newer_source` and `sibling_dep_info` on those rows to see which
  dependency justified the match. Check for active jobs and retained baselines
  before retiring either file.
- New game workspaces keep incremental state for the game and its host wrappers.
  Cargo reuses compiled SDK and registry dependencies from the project's private
  target. Editing a dependency outside the workspace recompiles that crate in
  full. For frequent edits to SDK Rust code through a game, enable
  `incremental = true` in a dev package override for that crate.
- SDK dev/test builds now use line-table debug information with unsplit symbols.
  Backtrace locations remain available; variable/type debugger inspection needs
  an explicit `CARGO_PROFILE_DEV_DEBUG=2` or `CARGO_PROFILE_TEST_DEBUG=2` rebuild.
  CI keeps its existing zero-symbol overrides. Release profiles are unchanged.
- Do not retain copied target caches in completed evidence or consolidate independent projects
  into a global Cargo target: the [build contract](../architecture/build-identities.md) records
  a correctness issue with shared unhashed Wasm libraries.

An explicit `ENGINE_BUILD_CACHE_SOURCE` hint can seed an absent project target
from a compatible trusted project's current cache. This creates independent
private copies, with no global cache, index or extra donor retention. It copies
only the selected host/Wasm profile's dependency/build/fingerprint slices;
incremental state, project package outputs, tests outside these slices and
publications are excluded. The complete seed is capped at 8 GiB and 50,000 files,
and requires free space for its logical size plus 1 GiB before copying. An
oversized, busy, stale or incompatible donor falls back to ordinary compilation.
The donor remains owned by its project and may be cleaned normally; the new
target follows this same per-project lifecycle. See the
[admission contract](../architecture/build-identities.md#optional-private-dependency-seeding).

## Completed disposable proofs

`build_storage.finish_proof(project)` runs after child processes stop, from the
proof owner's `finally` block. Interaction, build-domain, retained navigation,
asset-reimport, declared-asset, project-query and change-plan proofs use it on
success and failure. Retained project-workflow fixtures and generated desktop
fixtures also use it; explicitly supplied desktop projects remain untouched.
Sources, diagnostic logs, reports, saves and
exports remain. A failed cleanup is recorded in `storage_cleanup`, rather than
masking the original proof result. `--keep-build-cache` explicitly retains all
artifacts for an ongoing investigation; clean that project when finished.

The build-domain verifier writes command output directly to its run directory.
On POSIX it starts a fresh process group for each build or replay and stops that
group before inspecting or removing the private cache. This also covers a timed
out command and a compiler child that outlives its launcher.

These proof entrypoints require 12 GiB of free space before compilation.
This is headroom, not a guarantee of the final run's size. Build-domain cache
seeding requires a prior run made with `--keep-build-cache`; cache copies remain
private. Normal `engine verify` retains its active project's warm cache and never
assumes the project is disposable. Other proof owners must adopt the same teardown
when retaining a generated project; helpers that remove their whole temporary
project already dispose of its cache.

For disposable fixtures, [`engine verify --owned-fixture`](game-verification.md#resume-interrupted-verification)
cleans compiler caches after success and retains them after interruption for a
bounded interval (one hour by default, at most 24 hours from the original attempt).
Offline maintenance respects this lease. Expiry makes caches eligible for the
next cleanup; it does not run a background deletion process. Ordinary verification
never opts an actively developed project into this policy.

## Offline maintenance command

Stop project services, debugger/evaluation workers and Cargo first. Inspect:

```sh
python3 scripts/clean-build-artifacts.py --project PATH_TO_COMPLETED_PROJECT
python3 scripts/clean-build-artifacts.py --project PATH_TO_COMPLETED_PROJECT --apply
```

The default is read-only. Applying removes `.engine/target` and
`.engine/desktop-target`, and prunes ordinary `.engine/builds/<hash>` publications.
It preserves every ID referenced by build-status files, plus the newest two
publications per dev/release profile. `--keep-cache` prunes publications only;
`--keep-builds N` changes the recent-history count (minimum one).

The tool acquires nonblocking verification, build, desktop-build and project locks, checks open
files/current directories with `lsof`, and recomputes its plan under those locks.
Applying requires POSIX `flock` and `lsof`. Missing process inspection, in-use
artifacts, symlinked roots, mounted cache directories, malformed status or invalid
publication metadata refuse cleanup. Nested symlinks are unlinked without
following them. Unknown/staging publication names are retained for inspection.

If `.engine/debug` or `.engine/changes` exists, all publications are retained:
these systems can pin historical executables. This conservative check avoids
pretending that selected dev/release builds are the complete set of live roots.
Desktop publications, arbitrary targets elsewhere, source assets, journal history,
evidence and exports are outside the deletion scope. Old report hashes remain
evidence even when their obsolete executable has been pruned; rerunning it then
requires rebuilding the corresponding sources. Export packages are independent.

This is offline maintenance, not race-free online garbage collection. Do not start
new services or raw Cargo processes while applying it. Estimated bytes count
allocated blocks with hard links counted once per candidate; APFS shared extents
and filesystem snapshots can make the actual free-space change differ.

Deletion guards and lifecycle behavior run in SDK CI:

```sh
python3 scripts/check-build-storage.py
```

## Retaining test evidence and old packages

`test-results/` has an **8 GiB maintenance budget**. Before and after an evidence
run, check it without compiling anything:

```sh
python3 scripts/clean-test-artifacts.py --check
```

The shared Python `require_build_space` preflight also checks this budget and
refuses another disposable proof when it is exceeded. Direct Cargo commands,
independent tools and older JavaScript helpers do not all call that preflight;
their owners must run the explicit check. This is a maintenance gate, not a
filesystem quota or a promise that concurrent writers cannot exceed the limit.
No preflight deletes evidence automatically.

SDK checks that use [temporary Node bindings](../../scripts/node-fixture-bindings.mjs)
keep generated JavaScript and Wasm outside the report directory. The helper
removes its private directory after the module loads or the worker exits,
including after a failure. The original SDK build stays in `target`. Browser
packages and retained native-player replay bindings have separate lifetimes.

For repeated gameplay checks, pass `--gzip-snapshots` to
`check-animation-controller-browser.mjs`, `check-audio-games.mjs`,
`check-content2d-games.mjs`, `check-signal-animation.mjs` or
`check-signal-navigation.mjs`. The [collection check](../reference/ui-collections.md)
accepts the same option. They keep the complete observations and
continuation traces in `.json.gz` files. Reports, screenshots, requests
and action tapes keep their usual formats. Without the flag, the snapshot
files remain plain JSON. Follow the paths in `report.json` and use
`gzip -dc FILE.json.gz` to inspect a compressed file. File hashes cover
stored bytes. The `snapshot_storage` fields give the file count, original
JSON bytes and stored bytes for these snapshots only.

Stop proof writers, inspect the retirement plan, then apply it:

```sh
python3 scripts/clean-test-artifacts.py
python3 scripts/clean-test-artifacts.py --apply
python3 scripts/clean-test-artifacts.py --check
```

This separate tool operates only on this checkout's `test-results/`, never a
user's project or the SDK `target`. It retires compiled payloads of at least
1 MiB from runs with **no modification or metadata activity for seven days**.
Candidates are identified by Wasm, ELF, Mach-O or APK/IPA signatures, not merely
by a filename. `--minimum-age-days N` explicitly changes the retention window
(minimum one day). Files directly under `test-results/` are not retirement
candidates.

Reports, JSON traces, authored fixtures, saves, screenshots, source assets and
package metadata remain at their original paths. Recent packages remain runnable;
retired historical packages deliberately do not. Rebuild them before attempting
another replay. Existing reports remain evidence of their recorded build, not
proof that a removed executable is still present or that current sources pass.

Pin a run that must remain runnable with `touch test-results/RUN/.keep`.
Historical `.engine/debug` or `.engine/changes` records also pin the whole run.
New activity anywhere inside a run preserves the entire run. Symlinks are not
followed, hard-linked payloads are preserved, and nested mounts protect their run.
All retained material, including pins, counts toward the budget. If eligible
payload retirement cannot bring usage below budget, review the largest remaining
runs for a separately authorized archive or removal; do not silently delete
reports, remove pins or increase the budget to make a check pass.

Applying uses a nonblocking maintenance lock and `lsof`, rejects live users of
candidate runs, recomputes its plan and rechecks paths/activity after hashing.
Before unlinking, it durably writes each payload's path, SHA-256, original file
identity and size to `RUN/.retired-artifacts.json`. A removal is marked `removed`
only after unlinking. An interrupted run may leave `pending` entries; inspect
the file's presence rather than treating those as successful removal receipts.
Failure can leave earlier runs retired, with their receipts intact. This remains
offline maintenance: do not start new writers while it runs.

Check the safety rules without building the engine:

```sh
python3 scripts/check-evidence-storage.py
```

Tests cover recent activity, explicit/historical pins, symlinks and path
replacement, hard links, mounts, preservation of reports/saves/media, receipt
write failures, interrupted deletion, real open-file exclusion and the shared
proof budget gate.

The SDK dev/test profile disables incremental compilation. Warm dependency artifacts are still reused; this avoids accumulating several gigabytes of engine incremental graphs between focused proofs. Independent game workspaces retain their own profile policy and must still perform proof teardown. The 8GiB SDK maintenance trigger also covers old dependency/test artifacts left after feature-set changes.

Bundled-scene desktop acceptance fixtures have no `engine.toml`. Their proof owner
passes `legacy_desktop_fixture=True` to `finish_proof` from `finally`; this explicit
exception permits only `.engine/desktop-target`, requires the ordinary fixture
scene, and rejects any game target/publication tree. For an offline fixture owned
by the current task, inspect with `clean-build-artifacts.py --project PATH
--legacy-desktop-fixture`, then repeat with `--apply`. Normal projects still
require their manifest; this is not a general manifestless-directory cleaner.

## October 29 cache audit

The checkout occupied about 71 GiB: roughly 43 GiB of SDK Cargo output,
11 GiB in the active Workshop fixture, and 17 GiB of retained evidence. The
engine source under `crates/` was only 29 MiB. Multiple target triples, build
profiles and feature/dependency combinations retained many compiled variants;
for example, 130 `engine_features` library/metadata files occupied 7.2 GiB.
Disabling incremental compilation does not remove these ordinary Cargo outputs.

With the verification coordinator held at a completed build boundary and no
Cargo processes running, the audit removed 17.8 GiB of generated artifacts:
unused explicit-host/iOS/Android target caches, 697 SDK-owned library/metadata
files older than both October 28 and their own current crate source, and two
obsolete Workshop publications. Open-file checks preceded deletion. Current
executables retained identical hashes and the retained CLI passed `--help`.
Third-party dependencies, current native/Wasm caches, sources, reports, saves and
exports were preserved. This was an explicit inventory-based cleanup, not a
reusable age-only deletion policy.

After the final native/Wasm, browser and native device checks completed, normal
bounded Workshop cleanup removed another 14.9 GiB of compiler output and an
obsolete publication. The total inventoried removal was **32.7 GiB**. Current
selected/latest publications and the independently retained native app remain
usable without that compiler cache. Source, saves, reports and exports were kept.

At future SDK maintenance boundaries, inspect obsolete engine library variants
and unused target triples as well as incremental directories; deleting all of
`target` would unnecessarily discard useful dependencies. Explicitly retained
fixture caches must be cleaned when their follow-up finishes. Local deletion
inventories and checks are in `test-results/storage-audit-20261029/`.

The subsequent evidence-retention pass retired 426 compiled payloads from 184
runs inactive for at least seven days, removing another **10.17 GiB**. Evidence
usage fell to **7.46 GiB**. Metadata checks confirmed 26,017 retained files were
unchanged, all 426 removal receipts were verified, and the latest Workshop native
app retained its exact executable hash. That app's run has an explicit `.keep`
pin until a newer equivalent acceptance replaces it. Reports, saves, screenshots
and fixture sources remain available; the retired old packages need rebuilding
before execution. Local inventories, receipts and preservation checks are recorded
under the same audit directory. These are recorded audit figures, not live usage.
