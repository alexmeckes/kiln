# Authored fonts, shaping and plural text

Measured UI can opt into Rust-owned shaping with an explicit font entity:

```json
{"shaping":{"font":"e6000000-0000-4000-8000-000000000001","direction":"auto"},"wrap":"word"}
```

This is `engine.ui_text@1`. The referenced entity carries `engine.ui_font@1`:
`sha256`, `data_base64`, and nonempty `license`. The SHA-256 binds decoded OpenType
bytes. These are embedded font packets, shared by entity reference and carried
with ordinary scene/prefab transactions, exports and saves. They do not require
an external font service or asynchronous runtime asset registry. The scene/save
size limits still apply; large font families may need subsetting before import.
Keep the accompanying license/provenance intact. Fixture Noto fonts and notices
are retained under `crates/engine_features/assets/fonts/`.

`prepare_ui_font(bytes,license)` validates a packet in Rust. Agents can prepare
a guarded transaction request from local files with:

```sh
python3 scripts/prepare-ui-font.py --project ROOT --scene scenes/main.scene.json \
  --font path/to/font.ttf --license path/to/OFL.txt \
  --font-entity FONT_UUID --text-entity LABEL_UUID \
  --output ROOT/.engine/scratch/font.request.json
engine transact --project ROOT --request ROOT/.engine/scratch/font.request.json
```

The helper uses `engine inspect --source-only --project ROOT` before making the complete candidate. This read-only operation refuses builds/recovery and never starts gameplay; HTTP `/api/scene?path=...&source_only=true` and MCP `engine_inspect` with `source_only:true` use the same Project observation. It writes
only a fresh request, never authored source, and uses no build cache. Publication
runs the selected application's font/layout validation. Reconsider the edit after
a conflict; do not substitute newer guards. Repeated `--text-entity` binds several
existing UI labels to one font. Without those arguments it only creates/replaces
the shared packet. `engine ui-layout` then reports exact authored shaping without
startup. New font entities need no transform or UI component of their own.

## Placement and limits

The shaper uses pinned [Rustybuzz](https://docs.rs/rustybuzz/0.20.1/rustybuzz/) and
[unicode-bidi](https://docs.rs/unicode-bidi/0.3.18/unicode_bidi/). It resolves script
and directional runs, OpenType substitution/positioning and safe cluster line
breaks. Each line is reshaped after breaking so joining forms reflect its final
context. Word wrapping breaks at whitespace, then shaped/grapheme boundaries for
an overlong word; it is not dictionary-based language hyphenation. Start/end
alignment follows paragraph direction. Rich span boundaries also bound shaping;
keep a joining word in one span. Color, size and underline can vary by span.

The report retains logical plain text for accessibility and gives glyph IDs,
UTF-8 cluster offsets, positions, scales and outline paths. Browser SVG paints
these paths directly; it does not select a font or reshape the string. Thus no
FontFace loading is needed for this opt-in path. Legacy unshaped Roboto text and
its FontFace admission are unchanged. Glyph positions in layout include padding
and scroll; layout and painting remain read-only.

Bounds are four fonts, 2 MiB decoded per font and 4 MiB decoded in aggregate;
8192 glyphs per face; 16 shaped labels and 32 KiB combined logical text per UI
tree; existing 8192-byte text/128-span/256-line bounds per label. A report admits
8192 output glyphs, 2048 outline commands per glyph and 4 MiB of unique path
text. Exceeding a bound returns an error, including during wrapped layout; it
cannot panic from a width-dependent shape failure. Empty text has one line.

Fonts need TrueType or CFF outlines at face index zero. Variable fonts use their
default axes. Select an explicit font file for weight or slant: synthetic
bold/italic and extra letter spacing are rejected for shaped text. No system-font
fallback, color/bitmap emoji, font collections beyond index zero, vertical writing
or editable glyph-level caret API is provided. Missing glyphs are counted and
paint the font's missing-glyph outline; verifier allowances must remain explicit.

## Cardinal plural messages

`engine.ui_locale@1` dictionaries retain string templates and also accept:

```json
{"items":{"count":"n","forms":{"one":"{n} item","other":"{n} items"}}}
```

`engine.ui_localized@1.arguments.n` supplies a canonical unsigned decimal string,
0 through 2^53-1. No floating-point rounding or browser locale selection is used.
Forms may be zero/one/two/few/many/other; other is required. All forms must have the
same argument names after adding the count argument; a form can omit interpolating
its count. Literal argument expansion remains one pass, without parsing markup.

[PluralRules 7.0.2](https://docs.rs/intl_pluralrules/7.0.2/intl_pluralrules/) pins
CLDR 37 cardinal rules. Selection uses the resolved translation's exact locale,
then its base language when the exact rule is unavailable. Unknown languages
reject during catalog validation. The report includes `plural_category`,
`plural_form` and `plural_rules_locale`, alongside selected/resolved translation
locale and fallback status. Missing categories use other explicitly; this is
separate from dictionary fallback. Ordinal rules, gender, date/number formatting
and arbitrary message expressions are outside this contract.

## Evidence routes

Run feature `ui_shaping`, `ui_text`, `ui_layout`, `ui_widgets` tests and host tests.
`node scripts/check-ui-shaping.mjs NEW_DIRECTORY` builds the small engine-only
native/release-Wasm fixture with SDK caches and compares full glyph paths, layout,
localization and saved continuation. It writes a reusable scene with font notices.
After matching CLI/Wasm builds, run
`node scripts/check-ui-shaping-browser.mjs PROOF_DIRECTORY NEW_BROWSER_DIRECTORY`.
The browser helper compares actual Wasm reports with native, checks nonempty SVG
bounds and exact path/transform application, retains screenshots and ensures no
FontFaces or simulation changes. It tests browser SVG painting, not GPU text or
physical assistive-technology behavior.

The native desktop painter also consumes these exact glyph IDs, positions and
font packets. It does not reshape text through an OS font API. The combined
[UI fixture](ui-visuals.md#verification) covers browser and native painting.
