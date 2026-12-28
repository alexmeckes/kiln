# Production Asset Cooking & KTX2 Texture Compression (`kiln assets cook`, `kiln texture`, `kiln export --compress-textures`)

Kiln ships zero-dependency, deterministic, pure-Rust KTX2 block-compression
encoders (`BC7`, `BC1`, `BC4`, `BC5`, `ETC2`) alongside an embedded `.glb`
texture repacker and a 4-stage production asset cooker:

1. **Rig binary compression (`.rig` -> `KRIG2`)** — converts v1 JSON
   `engine-rig-clips` clip banks into compact binary v2 (`KRIG2`) assets using
   error-bounded keyframe pruning, constant-track collapsing, and 48-bit
   smallest-three quaternion quantization, then updates `clips_asset` references
   in every project scene and in discovered `prefabs/` documents while preserving
   canonical JSON formatting. Already-`KRIG2` rigs are skipped cleanly, and rigs
   whose motion range is too wide for `KRIG2`'s 16-bit translation/scale
   quantization keep their v1 JSON asset (see
   [Quantization bound](#quantization-bound)). The superseded v1 file is removed
   only when no project file still names it (see [Retained sources](#retained-sources)).
2. **Static mesh LOD chain generation (`LOD1`/`LOD2`)** — runs Kiln's bounded
   deterministic mesh simplifier over static opaque/masked single-primitive GLB
   meshes exceeding the target profile's triangle threshold, generating
   content-addressed simplified LOD GLBs and recording exact triangle and byte
   savings. Skinned, animated, morphed, blended, or already-simplified LOD
   meshes are skipped with diagnostic reasons.
3. **Pure-Rust KTX2 texture compression & embedded `.glb` repacking (`--compress-textures`)** —
   encodes eligible PNG/JPEG textures above `--texture-min-dim` (default `512px`)
   into content-addressed `.ktx2` files with a complete mipmap pyramid down to
   `1x1` and a spec-compliant Khronos DFD, rewrites scene/prefab texture
   references, and verifies every cooked file against
   `engine_assets::moldpack::parse_ktx2`:
   - **Alpha-bearing textures** (foliage, sprites, decals, UI) compress cleanly
     with pure-Rust **BC7** (`bc7_rgba_srgb` / `bc7_rgba_unorm`).
   - **Normal maps & linear data textures** compress with unit-normal mip
     renormalization as linear **BC7** (`bc7_rgba_unorm`) or explicit **BC5**
     (`bc5_rg_unorm`), while single-channel linear masks auto-select **BC4**
     (`bc4_r_unorm`).
   - **Auto block-alignment & max-dim resizing** — non-multiple-of-4 dimensions
     (such as `854x480` or `513x513`) are automatically resized to block-aligned
     dimensions by default (pass `--no-resize-to-block` to strictly skip them),
     and `--max-texture-dim <N>` clamps oversized textures while preserving
     aspect ratio.
   - **Embedded `.glb` texture repacking** — enabled automatically alongside
     `--compress-textures` (or standalone via `--compress-glb-textures`, or
     disabled via `--no-compress-glb-textures`). Repacks embedded PNG/JPEG
     textures inside `.glb` assets into `image/ktx2`, validates each repacked
     `.glb` via `CharacterAsset::parse`, rewrites scene/prefab `.glb` references,
     and reports exact savings under `glb_texture_compression`.
4. **Target platform budget validation (`web`, `mobile`, `desktop`)** — validates
   cooked bundle size, texture dimensions and KTX2 compression recommendations,
   mesh triangle counts, rig joint counts, and audio file sizes, emitting a
   structured JSON report with violations, warnings, and remediation tips.

## Standalone Texture CLI (`kiln texture compress` & `kiln texture inspect`)

Compress any PNG or JPEG texture into a validated full-mip `.ktx2` in one
command (zero external tools required):

```sh
kiln texture compress hero_albedo.png --format auto --compact
kiln texture compress brick_normal.png --normal-map --format bc5 --compact
kiln texture compress foliage.png --max-dim 1024 --resize-to-block --output foliage.ktx2
kiln texture compress sprite.png --format bc7 --dry-run --compact
```

Inspect any PNG, JPEG, or KTX2 texture's dimensions, format, color space, mip
count, alpha channel, GPU VRAM footprint, and recommended Kiln compression
format:

```sh
kiln texture inspect hero_albedo.png --compact
kiln texture inspect hero_albedo.ktx2 --compact
```

Both commands are also exposed over MCP as `kiln_texture_compress` and
`kiln_texture_inspect` (project-confined paths, accessible via `tools/call` or
`kiln mcp --all-tools`).

## Quickstart (`kiln assets cook` & `kiln export`)

Preview what `kiln assets cook` will compress, simplify, and flag without
modifying any files on disk (`--dry-run`):

```sh
target/debug/kiln assets cook --project examples/workshop-game --profile web --dry-run --compact
```

Preview with pure-Rust KTX2 texture compression and embedded `.glb` repacking
enabled (`--compress-textures`):

```sh
target/debug/kiln assets cook --project examples/workshop-game --profile web --compress-textures --dry-run --compact
```

Run a live cook against a project directory:

```sh
kiln assets cook --project <project-dir> --profile web --compress-textures --texture-format auto --max-texture-dim 2048
```

Compress textures on-the-fly during export without mutating source PNGs or GLBs
in `assets/` (`kiln export --compress-textures`):

```sh
kiln export \
  --project <project-dir> \
  --shell ship \
  --compress-textures \
  --texture-format auto \
  --max-texture-dim 2048
```

Run a 1-command non-destructive ship export with full 4-stage asset cooking
(`kiln export --cook`):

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
  --texture-format auto \
  --texture-min-dim 512 \
  --max-texture-dim 2048 \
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

## Supported KTX2 Formats (`--format` / `--texture-format`)

| Format | Bytes / 4x4 block | Alpha | Best For |
| --- | --- | --- | --- |
| `auto` (default) | 8 or 16 B | Yes (BC7) | Picks `BC7` for sRGB/alpha/normal/ORM and `BC4` for single-channel linear masks |
| `bc7` | 16 B | Full RGBA | High-quality sRGB albedo, foliage/UI with alpha, normal maps, ORM maps |
| `bc1` | 8 B | Opaque only | Compact opaque RGB textures when minimum size is prioritized |
| `bc4` | 8 B | Single-channel | Roughness, AO, metallic, and height masks |
| `bc5` | 16 B | Two-channel RG | High-precision tangent-space normal maps |
| `etc2` | 8 B | Opaque only | Mobile-oriented opaque RGB textures |

## CLI Flags

### `kiln texture compress` & `kiln texture inspect`

- `kiln texture compress <INPUT>` — Compress a PNG/JPEG file to full-mip KTX2.
  - `-o, --output <PATH>` — Output `.ktx2` path (default: `<input_stem>.ktx2`).
  - `--format <auto|bc7|bc1|bc4|bc5|etc2>` — Target block format (default `auto`).
  - `--color-space <auto|srgb|linear>` — Transfer function (default `auto`).
  - `--normal-map` — Force linear UNORM and unit-normal mip renormalization.
  - `--max-dim <PX>` — Aspect-ratio downsample if wider/taller than `<PX>`.
  - `--resize-to-block` / `--no-resize-to-block` — Auto-align non-multiple-of-4 dimensions (enabled by default).
  - `--power-of-two` — Snap dimensions to nearest power of two (`>= 4`).
  - `--dry-run` — Encode and validate in memory without writing to disk.
  - `--compact` — Emit single-line compact JSON output.
- `kiln texture inspect <FILE>` — Inspect a PNG, JPEG, or KTX2 file and print dimensions, format, color space, mip count, alpha presence, GPU VRAM footprint, and recommended compression format (`--compact` supported).

### `kiln assets cook`

- `--project <DIR>` — Project root containing `assets/` and `scenes/` (default `.`).
- `--profile <web|mobile|desktop>` — Target platform budget profile (default `web`).
- `--dry-run` — Compute the full compression, LOD, texture, and budget report with zero filesystem mutations.
- `--compress-textures` — Encode eligible PNG/JPEG textures above `--texture-min-dim` into full-mip pure-Rust KTX2, and repack embedded `.glb` textures unless `--no-compress-glb-textures` is passed.
- `--texture-format <auto|bc7|bc1|bc4|bc5|etc2>` — Block-compression codec (default `auto`).
- `--texture-min-dim <PX>` — Minimum texture max-dimension (strictly greater than this threshold) eligible for compression (default `512`).
- `--max-texture-dim <PX>` — Aspect-ratio clamp textures exceeding `<PX>` before compression.
- `--resize-to-block` / `--no-resize-to-block` — Auto-align non-multiple-of-4 textures (enabled by default; `--no-resize-to-block` skips them with `not_block_aligned`).
- `--compress-glb-textures` / `--no-compress-glb-textures` — Explicitly enable or disable embedded `.glb` texture repacking.
- `--max-bundle-mb <N>` — Override the profile's maximum bundle size in MiB.
- `--rig-translation-tol <F>` — Max Euclidean translation error in rig units for `KRIG2` pruning (default `0.0005`).
- `--rig-rotation-tol-deg <F>` — Max rotation angular error in degrees for `KRIG2` pruning (default `0.05`).
- `--lod-ratios <R1,R2,...>` — Strictly decreasing triangle ratios in `(0.0, 1.0)` (default `0.5,0.25`, max 4 tiers).
- `--lod-min-tris <N>` — Override the minimum triangle count for generating LOD tiers.
- `--lod-max-error <F>` — Max mesh-local vertex displacement for simplification (default `2.0`).
- `--compact` — Emit single-line compact JSON output.

### `kiln export --compress-textures` & `kiln export --cook`

- `--compress-textures` — Compress standalone PNG/JPEG and embedded `.glb` textures inside the exported bundle (`dist/`) without mutating source files in `assets/`, updating `scene.json`/`world.json`, `assets.index.json`, and `export-manifest.json`, and reporting savings under `result.texture_compression` and `result.glb_texture_compression`.
- `--texture-format <auto|bc7|bc1|bc4|bc5|etc2>` — Texture codec override for `--compress-textures` or `--cook` (default `auto`).
- `--max-texture-dim <PX>` — Max texture dimension override for `--compress-textures` or `--cook`.
- `--cook` — Run full 4-stage asset cooking non-destructively on the exported output bundle (source project files on disk are never modified), keep `export-manifest.json` and `assets.index.json` SHA-256 hashes consistent, and embed `cook_report` in the export JSON output and manifest.
- `--cook-profile <web|mobile|desktop>` — Override the budget profile used by `--cook` (defaults from `--target`: `web` for web, `mobile` for Android/iOS, `desktop` for macOS/Windows/Linux). Requires `--cook`.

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
- `result.texture_compression` — `enabled`, counts, `scenes_updated`, `raw_file_bytes_total`, `raw_rgba_bytes_total`, `cooked_bytes_total`, `gpu_bytes_total`, `vram_bytes_saved`, per-texture entries (`old_id`, `new_id`, `width`, `height`, `resized_from`, `mip_levels`, `has_alpha`, `is_normal_map`, `color_space`, `format`, `encoder`, `vram_compression_ratio`), `skipped` diagnostics, and `retained_count`/`retained` as for rigs.
- `result.glb_texture_compression` — `enabled`, `glbs_scanned`, `glbs_repacked_count`, `images_compressed_total`, `original_glb_bytes_total`, `repacked_glb_bytes_total`, `bytes_saved_total`, `gpu_bytes_total`, `scenes_updated`, per-GLB `repacked` entries (`old_id`, `new_id`, `compressed_images`, `skipped_images`), `skipped` diagnostics, and `retained_count`/`retained`.
- `result.budget_audit` — `passed`, `total_bytes_before`, `total_bytes_after`, `bytes_saved`, `violations`, `warnings`, and actionable `remediation_tips`. Totals count each file in `assets/` once, including retained assets and cooked output that already existed or that several sources share.

## Retained sources

After rewriting references, the cooker searches the raw contents of the remaining
project files, including import recipes, source code, and pinned prefab revisions
under `.engine/prefabs/`, for each superseded asset ID. Media files, other hidden
directories, `target` and `node_modules`, exported packages, and top-level `dist`,
`exports`, and `test-results` directories are not searched. A superseded
`.rig`, `.glb`, PNG, or JPEG stays in `assets/` and is listed in the `retained`
array of its stage (`result.rig_compression`, `result.texture_compression`, or
`result.glb_texture_compression`) when:

- `still_referenced` — `details` lists files that still name it, such as a prefab
  that is not valid JSON or a recipe that pins it. Fix the reference and cook again.
  A subdirectory with its own `engine.toml` is a separate project: its documents are
  searched but never rewritten, so cook that project to update them.
- `reference_scan_incomplete` — `details` lists what could not be searched: a
  symlink, an unreadable file, a file above 16 MiB, or a project above 20,000
  entries, 32 directory levels, or 256 MiB of searched content.
- `remove_failed` — the file could not be deleted.

`--dry-run` predicts the first two reasons. Scene undo history is not searched, so
commit the project before cooking if you may need to restore a removed source.

When `--cook` is passed to `kiln export`, the same structured report is returned
under `result.cook_report` and persisted in `export-manifest.json`.

## Related Guides

- [Static mesh simplification and streamed detail](../reference/mesh-lod.md)
- [Tracked assets and reviewed reimport](../reference/asset-pipeline.md)
- [Web shipping shell](web-shipping.md)
