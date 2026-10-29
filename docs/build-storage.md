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

- Engine-managed compilation defaults to two jobs, consistently across builds,
  tests and exports. Use `engine.toml` `[build].jobs` (1–64) to change the limit;
  caller `CARGO_BUILD_JOBS` does not invalidate a publication. Direct Cargo commands
  still need their own job limit. See [stable settings](build-identities.md#stable-project-build-settings).
- Keep one warm `.engine/target` per active game. Use `engine verify --mode
iteration` during edits and full verification at acceptance boundaries.
- Keep the SDK's `target` while actively developing; inspect its size at task
  completion. At 8 GiB, inventory generated directories and decide which are
  unused after Cargo, services and proof children stop. Prune only explicitly
  identified unused generated paths; retain the current CLI and reusable
  dependencies until acceptance finishes. Do not use `cargo clean` for this
  maintenance: profile cleanup removes active executables, and `--target` does
  not guarantee isolation from host artifacts. Record the paths and measured
  sizes before deletion, and verify the retained CLI afterward.
- SDK dev/test builds now use line-table debug information with unsplit symbols.
  Backtrace locations remain available; variable/type debugger inspection needs
  an explicit `CARGO_PROFILE_DEV_DEBUG=2` or `CARGO_PROFILE_TEST_DEBUG=2` rebuild.
  CI keeps its existing zero-symbol overrides. Release profiles are unchanged.
- Do not retain copied target caches in completed evidence or consolidate independent projects
  into a global Cargo target: the [build contract](build-identities.md) records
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
[admission contract](build-identities.md#optional-private-dependency-seeding).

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

These proof entrypoints require 12 GiB of free space before compilation.
This is headroom, not a guarantee of the final run's size. Build-domain cache
seeding requires a prior run made with `--keep-build-cache`; cache copies remain
private. Normal `engine verify` retains its active project's warm cache and never
assumes the project is disposable. Other proof owners must adopt the same teardown
when retaining a generated project; helpers that remove their whole temporary
project already dispose of its cache.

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

The tool acquires nonblocking build, desktop-build and project locks, checks open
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
