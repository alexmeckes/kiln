# Palette fixture

Generic engine fixture data for the palette cases (`cases/palette.rs`,
`scripts/pixel-presentation/cases/palette.mjs`). It is not a game palette: the 48
colours are chosen by a seeded generator so the cases can prove properties, and a game's
own palette and grades stay in its repository.

Regenerate with `python3 test-assets/pixel-art/palette/make_palette.py` (Python 3.9
standard library only, deterministic); `--check` regenerates in memory and fails if a
committed output differs (the JSON byte for byte, the PNGs pixel for pixel).

| File | What it is |
| --- | --- |
| `palette48.json` | 48 sRGB colours as `"#rrggbb"`, sorted by luma. Each colour is alone in its cell of the 16³ and of the 32³ nearest grid, none is a grid point (a plain nearest identity LUT would move every one), and 16 have every channel at or below `0x30`, where an 8-bit linear target merges adjacent codes. |
| `snap16.png`, `snap32.png` | A 16³ and a 32³ LUT strip where every grid point holds the nearest palette colour, so a `nearest` lookup is the identity on all 48 colours. |
| `identity32.png` | The plain identity cube: grid point `i` holds `round(i · 255 / 31)`. With `filter: linear` it returns every byte unchanged. |
| `grade16.png` | `snap16` followed by a grade: palette rank `i` (by luma) maps to rank `(i + 17) mod 48`, so every colour maps to a different palette colour. A stand-in for a day/night grade; with `snap16` it feeds the dither crossfade. |

## Strip layout

The layout a LUT generator must write (`docs/architecture/pixel-presentation.md`, "Tone, palette
exactness and LUTs"; `engine_render/src/renderer_lut.rs`):

- A cube of edge `N` (16 or 32) is an `N² × N` PNG, row 0 at the top.
- The texel for the sRGB-encoded channel indices `(r, g, b)` is `x = b·N + r`, `y = g`.
- A channel byte `v` indexes `round(v / 255 · (N − 1))` for `nearest` (ties upward);
  `linear` interpolates the eight surrounding grid points.
- Grid point `i` of an identity cube holds `round(i · 255 / (N − 1))`.
- `dither` takes LUT B instead of LUT A at internal pixel `(x, y)` (internal-image
  coordinates, overscan excluded) when `bayer(x mod 4, y mod 4) < round(blend · 16)`,
  with the 4×4 Bayer matrix `0 8 2 10 / 12 4 14 6 / 3 11 1 9 / 15 7 13 5`.
