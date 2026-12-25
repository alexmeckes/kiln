# Production Asset Cooking (`kiln assets cook` & `kiln export --cook`)

`kiln assets cook` runs a deterministic, zero-compile, 4-stage production asset
pipeline over a Kiln project — and `kiln export --cook` runs the same cooker
non-destructively on your exported shipping bundle without modifying source
files:

1. **Rig binary compression (`.rig` -> `KRIG2`)** — converts v1 JSON
   `engine-rig-clips` clip banks into compact binary v2 (`KRIG2`) assets using
   error-bounded keyframe pruning, constant-track collapsing, and 48-bit
   smallest-three quaternion quantization, then updates `clips_asset` references
   in project scenes while preserving canonical JSON formatting. Already-`KRIG2`
   rigs are skipped cleanly.
2. **Static mesh LOD chain generation (`LOD1`/`LOD2`)** — runs Kiln's bounded
   deterministic mesh simplifier over static opaque/masked single-primitive GLB
   meshes exceeding the target profile's triangle threshold, generating
   content-addressed simplified LOD GLBs and recording exact triangle and byte
   savings. Skinned, animated, morphed, blended, or already-simplified LOD
   meshes are skipped with diagnostic reasons.
3. **Pure-Rust BC1 KTX2 texture compression (`--compress-textures`)** — encodes
   eligible opaque, block-aligned (dimensions multiples of 4, `<= 4096px`)
   PNG/JPEG textures above `--texture-min-dim` (default `512px`) into
   content-addressed `.ktx2` files with a complete linear-light box-filtered mip
   pyramid down to `1x1` and a spec-compliant Khronos DFD (`BC1_RGB_SRGB_BLOCK`
   for color textures, `BC1_RGB_UNORM_BLOCK` for linear maps), rewrites scene
   texture references, and verifies every cooked file against
   `engine_assets::moldpack::parse_ktx2`. If `toktx` is installed on `PATH`,
   Kiln attempts external BC7 encoding first and falls back seamlessly to
   pure-Rust BC1. Alpha-bearing or non-multiple-of-4 textures are skipped with
   clear diagnostics.
4. **Target platform budget validation (`web`, `mobile`, `desktop`)** — validates
   cooked bundle size, texture dimensions and KTX2 compression recommendations,
   mesh triangle counts, rig joint counts, and audio file sizes, emitting a
   structured JSON report with violations, warnings, and remediation tips.

## Quickstart

Preview what `kiln assets cook` will compress, simplify, and flag without
modifying any files on disk (`--dry-run`):

```sh
target/debug/kiln assets cook --project examples/workshop-game --profile web --dry-run --compact
```

Preview with pure-Rust BC1 KTX2 texture compression enabled (`--compress-textures`):

```sh
target/debug/kiln assets cook --project examples/workshop-game --profile web --compress-textures --dry-run --compact
```

Run a live cook against a project directory:

```sh
kiln assets cook --project <project-dir> --profile web --compress-textures
```

Run a 1-command non-destructive ship export with asset cooking (`kiln export --cook`):

```sh
kiln export \
  --project <project-dir> \
  --shell ship \
  --cook \
  --cook-profile web
```

Override platform budgets or tuning tolerances explicitly:

```sh
kiln assets cook \
  --project <project-dir> \
  --profile mobile \
  --compress-textures \
  --texture-min-dim 512 \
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

### `kiln assets cook`

- `--project <DIR>` — Project root containing `assets/` and `scenes/` (default `.`).
- `--profile <web|mobile|desktop>` — Target platform budget profile (default `web`).
- `--dry-run` — Compute the full compression, LOD, texture, and budget report with zero filesystem mutations.
- `--compress-textures` — Encode eligible opaque, block-aligned PNG/JPEG textures above `--texture-min-dim` into full-mip BC1 KTX2 (or BC7 via `toktx` when available on `PATH`).
- `--texture-min-dim <PX>` — Minimum texture max-dimension (strictly greater than this threshold) eligible for `--compress-textures` (default `512`).
- `--max-bundle-mb <N>` — Override the profile's maximum bundle size in MiB.
- `--rig-translation-tol <F>` — Max Euclidean translation error in rig units for `KRIG2` pruning (default `0.0005`).
- `--rig-rotation-tol-deg <F>` — Max rotation angular error in degrees for `KRIG2` pruning (default `0.05`).
- `--lod-ratios <R1,R2,...>` — Strictly decreasing triangle ratios in `(0.0, 1.0)` (default `0.5,0.25`, max 4 tiers).
- `--lod-min-tris <N>` — Override the minimum triangle count for generating LOD tiers.
- `--lod-max-error <F>` — Max mesh-local vertex displacement for simplification (default `2.0`).
- `--compact` — Emit single-line compact JSON output.

### `kiln export --cook`

- `--cook` — Run asset cooking non-destructively on the exported output bundle (source project files on disk are never modified), keep `export-manifest.json` and `assets.index.json` SHA-256 hashes consistent, and embed `cook_report` in the export JSON output and manifest.
- `--cook-profile <web|mobile|desktop>` — Override the budget profile used by `--cook` (defaults from `--target`: `web` for web, `mobile` for Android/iOS, `desktop` for macOS/Windows/Linux). Requires `--cook`.

## Output Schema

`kiln assets cook` returns Kiln's standard JSON envelope (`{"ok": true, "result": ...}`):

- `result.ok` / `result.budget_audit.passed` — `true` when zero budget violations occurred.
- `result.rig_compression` — counts, `scenes_updated`, total byte savings, and per-rig entries (`old_id`, `new_id`, `raw_bytes`, `cooked_bytes`, `compression_ratio`, `keys_before`, `keys_after`, `constant_tracks_collapsed`).
- `result.mesh_lods` — generated LOD chains with per-tier `asset_id`, `triangles`, `triangles_saved`, `reduction_percent`, and `bytes_saved_vs_lod0`, plus `skipped` diagnostics.
- `result.texture_compression` — `enabled`, counts, `scenes_updated`, `raw_file_bytes_total`, `raw_rgba_bytes_total`, `cooked_bytes_total`, `gpu_bytes_total`, `vram_bytes_saved`, per-texture entries (`old_id`, `new_id`, `width`, `height`, `mip_levels`, `color_space`, `format`, `encoder`, `vram_compression_ratio`), and `skipped` diagnostics.
- `result.budget_audit` — `passed`, `total_bytes_before`, `total_bytes_after`, `bytes_saved`, `violations`, `warnings`, and actionable `remediation_tips`.

When `--cook` is passed to `kiln export`, the same structured report is returned
under `result.cook_report` and persisted in `export-manifest.json`.

## Related Guides

- [Static mesh simplification and streamed detail](../reference/mesh-lod.md)
- [Tracked assets and reviewed reimport](../reference/asset-pipeline.md)
- [Web shipping shell](web-shipping.md)
