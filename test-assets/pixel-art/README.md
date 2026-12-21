# Pixel art test fixture

What the pixel presentation checks (`scripts/check-pixel-presentation.py` and
`scripts/check-pixel-presentation-browser.mjs`) render and compare. It is a
fixture, not a game: primitives, generated scenes and generated data, no game
content, no hand-made art. Nothing from a game enters the engine through here.

- **Primitives only.** Scenes are built in code from boxes and spheres with flat
  `engine.material@1` colours, an orthographic camera and a few lights. The Rust
  builders live in `crates/engine_render/examples/pixel_presentation/cases/`; the
  example writes every scene it renders to `fixture.json`, and the browser check
  replays exactly those scenes. There is no second copy of a scene in JavaScript.
- **One subdirectory per feature.** Data a feature's cases share goes in
  `test-assets/pixel-art/<feature>/`. Each pixel package adds its own directory and
  its own `cases/<feature>.rs` / `cases/<feature>.mjs` pair, then one line in each
  registry (`cases/mod.rs`, `scripts/pixel-presentation/cases/index.mjs`).
- **Generated, not stored.** Frames are produced by the checks into a fresh output
  directory (`native.json`, PNGs, `fixture.json`, `browser.json`); none are
  committed, and no golden hash is stored here. The native checks compare the
  existing `runtime_rendering` hashes against another git ref, and the new cases
  assert structure (uniform blocks, exact bars, byte-identical re-renders) rather
  than a recorded image.

## `sprites/`

`sprites.png` is a 64×64 RGBA atlas written by `make_sprites.py` (four frames: a 16×24 and a
15×23 frame whose texels are all distinct, a 16×24 frame with a one-texel transparent
border, and a solid magenta 16×24 frame). The `pixel_sprites/` cases decode it for their
expected texels.

## `fit/`

`fit/fit-table.json` is the contract's integer-fit table
(`docs/architecture/pixel-presentation.md`, "Integer fit") as data: the settings block the rows use
(`min_internal` [240, 480], `max_internal` [420, 760], `pixel_world_size` 0.0260417)
and, for each of the 12 surfaces, `k`, the internal size, the `fit` kind and the
origin `floor((W - w·k) / 2)`. The `renderer_pixel.rs` unit test and the fit cases
read it. Capture is limited to 2048 pixels per side, so the seven rows taller than
that (1170×2532, 1179×2556, 1320×2868, 1080×2400, 1440×3200, 1620×2160 and
2064×2752) are proven by the unit test and the byte-count test, not by a capture;
the fit cases capture 1080×1920 and 1920×1080 from the table, and 540×960,
1000×1800, 1921×1081 and 200×300 beyond it.

## `palette/`

`palette/palette48.json` (48 generic sRGB colours, each alone in its cell of the 16³ and
32³ nearest grids), the four LUT strips generated from it (`snap16.png`, `snap32.png`,
`identity32.png`, `grade16.png`) and `make_palette.py`, which regenerates them
(`--check` compares). The palette cases render 48 emissive-only quads, one per colour,
at 768×576 in pixel mode (k = 4, 8×6 cells of 24×24 internal pixels) and prove tone
`none` byte-exact, the counterfactual 8-bit linear target, identity and snap LUTs, and
the dither crossfade. The example's `--palette FILE.json` replaces `palette48.json` in
`palette/unlit48` and the counterfactual only; the LUT cases keep the fixture palette
their strips were generated from. The LUT strips are admitted as texture assets under
their sha256 ids, and `fixture.json` carries their bytes for the browser check. See
`palette/README.md` for the strip layout.

## `toon/`

`toon/make_toon.py` (Python 3.9 standard library, deterministic; `--check` compares) writes
the data the `toon/` cases share: `ramp.json` and `ramp.png` (a 4-band by 4-row ramp
atlas of 16 distinct colours, none magenta, the cases' clear colour), `rowindex.png` (a
4×4 base-colour texture whose red byte is a Latin square of rows 0..3, with decoy green and
blue) and `kit.glb` (one mesh, two primitives named `body` and `trim`, two 0.5 m boxes).
The cases render face-on boxes, a quad and a sphere under one directional light in pixel
mode at 64×64 internal (k = 4), so intensity equals `light_scale` and each colour names
its row and band. They check part rows and a colour-only row swap, a sphere whose pixel
set is the ramp colours, texel rows, glint on both sides of its threshold and per-pixel
Bayer dither against independent references. The Bayer cell of a visible pixel includes
the pixel block's overscan (see [toon materials](../../docs/reference/toon-materials.md)).
