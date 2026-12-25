# Production Asset Cooking (`kiln assets cook`)

`kiln assets cook` runs a deterministic, zero-compile, 3-stage production asset
pipeline over a Kiln project:

1. **Rig binary compression (`.rig` -> `KRIG2`)** — converts v1 JSON
   `engine-rig-clips` clip banks into compact binary v2 (`KRIG2`) assets using
   error-bounded keyframe pruning, constant-track collapsing, and 48-bit
   smallest-three quaternion quantization, then updates `clips_asset` references
   in every project scene and in discovered `prefabs/` documents while preserving
   canonical JSON formatting. Already-`KRIG2` rigs are skipped cleanly, and rigs
   whose motion range is too wide for `KRIG2`'s 16-bit translation/scale
   quantization keep their v1 JSON asset (see
   [Quantization bound](#quantization-bound)). The superseded v1 file is removed
   only when no project file still names it (see [Retained rigs](#retained-rigs)).
2. **Static mesh LOD chain generation (`LOD1`/`LOD2`)** — runs Kiln's bounded
   deterministic mesh simplifier over static opaque/masked single-primitive GLB
   meshes exceeding the target profile's triangle threshold, generating
   content-addressed simplified LOD GLBs and recording exact triangle and byte
   savings. Skinned, animated, morphed, blended, or already-simplified LOD
   meshes are skipped with diagnostic reasons.
3. **Target platform budget validation (`web`, `mobile`, `desktop`)** — validates
   cooked bundle size, texture dimensions and KTX2 compression recommendations,
   mesh triangle counts, rig joint counts, and audio file sizes, emitting a
   structured JSON report with violations, warnings, and remediation tips.

## Quickstart

Preview what `kiln assets cook` will compress, simplify, and flag without
modifying any files on disk (`--dry-run`):

```sh
target/debug/kiln assets cook --project examples/workshop-game --profile web --dry-run --compact
```

Run a live cook against a project directory:

```sh
kiln assets cook --project <project-dir> --profile web
```

Override platform budgets or tuning tolerances explicitly:

```sh
kiln assets cook \
  --project <project-dir> \
  --profile mobile \
  --max-bundle-mb 40 \
  --rig-translation-tol 0.0005 \
  --rig-rotation-tol-deg 0.05 \
  --lod-ratios 0.5,0.25 \
  --dry-run
```

## Target Platform Profiles

| Metric | `web` (default) | `mobile` | `desktop` |
| --- | --- | --- | --- |
| Max cooked bundle size (`--max-bundle-mb`) | `25 MiB` | `50 MiB` | `250 MiB` |
| Max single texture dimension | `2048 px` | `2048 px` | `4096 px` |
| Uncompressed PNG/JPEG KTX2 warning | `> 512 px` | `> 512 px` | none |
| Max mesh triangle count | `50,000` | `30,000` | `200,000` |
| Max rig joint count | `128` | `64` | `256` |
| Max single audio file size | `4 MiB` | `4 MiB` | `16 MiB` |
| Auto-LOD triangle threshold (`--lod-min-tris`) | `2,000` | `1,000` | `5,000` |

## CLI Flags

- `--project <DIR>` — Project root containing `assets/` and `scenes/` (default `.`).
- `--profile <web|mobile|desktop>` — Target platform budget profile (default `web`).
- `--dry-run` — Compute the full compression, LOD, and budget report with zero filesystem mutations.
- `--max-bundle-mb <N>` — Override the profile's maximum bundle size in MiB.
- `--rig-translation-tol <F>` — Max Euclidean translation error in rig units for `KRIG2` pruning (default `0.0005`).
- `--rig-rotation-tol-deg <F>` — Max rotation angular error in degrees for `KRIG2` pruning (default `0.05`).
- `--lod-ratios <R1,R2,...>` — Strictly decreasing triangle ratios in `(0.0, 1.0)` (default `0.5,0.25`, max 4 tiers).
- `--lod-min-tris <N>` — Override the minimum triangle count for generating LOD tiers.
- `--lod-max-error <F>` — Max mesh-local vertex displacement for simplification (default `2.0`).
- `--compact` — Emit single-line compact JSON output.

## Quantization bound

`--rig-translation-tol` bounds keyframe *pruning*. Retained animated translation
and scale keys are additionally stored in 16 bits per axis over the track's
range, an error of up to `extent / 131070` per axis. The cook reconstructs every
retained key and accepts the rig only if that extra Euclidean error is at most
the configured tolerance or the default `0.0005`, whichever is larger. The floor
keeps ordinary rigs compressible at `--rig-translation-tol 0`, which means "prune
only exactly reproducible keys". Total error on a cooked track is therefore at
most the pruning tolerance plus the quantization bound.

Tracks can exceed the bound once they span roughly 65 units on one axis (about
38 on all three), or sit so far from the origin (thousands of units) that `f32`
rounding alone exceeds it. Such a rig keeps its original v1 JSON asset and scene
references, is not an error, and is listed in `rig_compression.skipped`. Pass a
larger `--rig-translation-tol` to accept the extra error and compress it anyway.
`kiln export` applies the same rule with default tolerances; both the native and
web players load v1 JSON `.rig` assets.

## Output Schema

`kiln assets cook` returns Kiln's standard JSON envelope (`{"ok": true, "result": ...}`):

- `result.ok` / `result.budget_audit.passed` — `true` when zero budget violations occurred.
- `result.rig_compression` — counts, `scenes_updated`, total byte savings, and per-rig entries (`old_id`, `new_id`, `raw_bytes`, `cooked_bytes`, `compression_ratio`, `keys_before`, `keys_after`, `constant_tracks_collapsed`). `skipped` lists rigs left untouched with a `reason`: `already_krig2` (counted by `skipped_already_v2_count`) or `quantization_tolerance_exceeded` (counted by `kept_v1_count`, with the offending clip, joint, and error in `detail`). `retained_count` and `retained` (`old_id`, `path`, `bytes`, `reason`, `details`) list superseded rigs left on disk.
- `result.mesh_lods` — generated LOD chains with per-tier `asset_id`, `triangles`, `triangles_saved`, `reduction_percent`, and `bytes_saved_vs_lod0`, plus `skipped` diagnostics.
- `result.budget_audit` — `passed`, `total_bytes_before`, `total_bytes_after`, `bytes_saved`, `violations`, `warnings`, and actionable `remediation_tips`. Totals count each file in `assets/` once, including retained rigs and cooked output that already existed or that several source rigs share.

## Retained rigs

After rewriting references, the cooker searches the raw contents of the remaining
project files, including import recipes, source code, and pinned prefab revisions
under `.engine/prefabs/`, for each superseded asset ID. Media files, other hidden
directories, `target` and `node_modules`, exported packages, and top-level `dist`,
`exports`, and `test-results` directories are not searched. An old `.rig` stays
in `assets/` and is listed in `result.rig_compression.retained` when:

- `still_referenced` — `details` lists files that still name it, such as a prefab
  that is not valid JSON or a recipe that pins it. Fix the reference and cook again.
  A subdirectory with its own `engine.toml` is a separate project: its documents are
  searched but never rewritten, so cook that project to update them.
- `reference_scan_incomplete` — `details` lists what could not be searched: a
  symlink, an unreadable file, a file above 16 MiB, or a project above 20,000
  entries, 32 directory levels, or 256 MiB of searched content.
- `remove_failed` — the file could not be deleted.

`--dry-run` predicts the first two reasons. Scene undo history is not searched, so
commit the project before cooking if you may need to restore a removed rig.

## Related Guides

- [Static mesh simplification and streamed detail](../reference/mesh-lod.md)
- [Tracked assets and reviewed reimport](../reference/asset-pipeline.md)
- [Web shipping shell](web-shipping.md)
