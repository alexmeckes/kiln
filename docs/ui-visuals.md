# UI images, themes and native widgets

The shared Rust layout report now resolves image slices and styles for browser
and native painting. Discover `engine.ui_image@1`, `engine.ui_theme@1` and
`engine.ui_style@1` with `engine discover`; author them with the ordinary guarded
scene operations. None of these components runs game callbacks.

## Images and nine-slice panels

Add this component beside `engine.ui@1`:

```json
{
  "texture": "CONTENT_SHA256",
  "size": [128, 128],
  "source": [0, 0, 128, 128],
  "insets": [12, 12, 12, 12],
  "tint": [1, 1, 1, 1]
}
```

Replace the placeholder with the imported texture's immutable hash.
`size` is the actual full texture size. `source` is atlas x/y/width/height;
`insets` is top/right/bottom/left in source pixels. Zero insets give a stretched
icon. Otherwise the center and edges stretch while corners retain their size.
Very small destinations proportionally shrink opposing borders. Sampling is
nearest; use appropriately sized source art. `tint` defaults to white and
multiplies encoded-sRGB image RGB and alpha independently, matching UI paint.
All four channels must be finite within 0–1. For a fade, lower tint alpha; the
rectangle, hit geometry and asset ownership remain unchanged.

Measured `engine.ui_text@1` supports `vertical_align: "start" | "center" | "end"`
(default `start`). It aligns the complete measured block inside the element's
`engine.ui_layout@1` padding, including shaped glyphs and decorations. Padding
uses top/right/bottom/left order. Horizontal `align` is independent. Overflowing
text retains its leading edge and scroll range; automatic height still follows
measured content. These are shared layout operations, not CSS-only adjustments.

The runtime produces at most nine local rectangles, and both adapters apply
ancestor clipping. Images paint behind text. Typed form widgets use a separate image element
behind them; an image attached directly to a form widget is rejected. Virtual collections instead support bounded per-item images through [cell presentation](ui-collections.md#reusable-cell-presentation). Source rectangles must be inside
the image and retain a nonempty center. Dimensions are 1–4096 with at most 4,194,304 pixels per texture, at most 128
distinct UI textures and 32 MiB of decoded RGBA across the complete UI.
Hidden images remain typed asset dependencies and must pass candidate admission.
Browser admission verifies hashes, encoded limits and header dimensions before
decoding, then confirms decoded dimensions. Failed or cancelled candidates retain
the preceding admitted images. Native workers retain a ledger-accounted CPU
base-level texture copy alongside GPU data; it is released with resource ownership.

## Reusable named styles

A theme entity needs no UI rectangle. Example `engine.ui_theme@1`:

```json
{
  "styles": {
    "primary": {
      "font_size": 20,
      "padding": [8, 12, 8, 12],
      "gap": 8,
      "normal": {
        "color": [1, 1, 1, 1],
        "background": [0.08, 0.12, 0.18, 1],
        "border_color": [0.3, 0.5, 0.7, 1],
        "border_width": 2
      },
      "hover": { "background": [0.1, 0.3, 0.45, 1] },
      "pressed": { "background": [0.05, 0.5, 0.7, 1] },
      "focused": { "border_color": [1, 0.7, 0.1, 1] },
      "disabled": { "color": [0.45, 0.45, 0.45, 1] }
    }
  }
}
```

The control's `engine.ui_style@1` names that theme UUID and style:

```json
{ "theme": "d6000000-0000-4000-8000-000000000090", "name": "primary", "overrides": {}, "disabled": false }
```

Use the actual theme UUID. Themes contain 1–64 names. A local-only style omits
`theme` and leaves `name` empty. Local overrides replace supplied theme fields.
Font size, padding and gap affect the shared base layout; state rules contain
only paint fields. State precedence is disabled, pressed, focused, hover, normal.
Each state overlays normal paint independently. Color changes affect text runs
matching the base color; distinctly colored rich spans retain their emphasis.
Border width is 0–32; colors are finite RGBA in 0–1. Style paint overrides
the base UI component colors. Leave a style color unspecified when a sequence
should animate the corresponding base UI property.

Hover, focus and press are device observations, not checkpoint state. They never
move hit rectangles. Explicit style disable suppresses that element's actions
and widget edits; it does not recursively disable descendants.

## Native typed controls

The native desktop player accepts text entry, toggle, slider, select and list
widgets. It emits the same revision-guarded messages as the browser, with values
committed only by the fixed-tick widget system. Load/focus loss clears drafts and
capture; a changed value revision or entity incarnation discards stale edits.

Tab/Shift-Tab move focus. Text supports committed OS text, grapheme-safe deletion,
Left/Right/Home/End selection, Shift extension, select-all and Escape cancellation.
Pointer activation focuses text at its end. Sliders use pointer release and arrow
keys; selects cycle enabled options; lists use arrow focus and Space toggles, with a bounded visible window that
follows the focused row and retains original option indices across disabled rows.
Native painting consumes shared authored-font glyphs without reshaping them.
Browser form widgets retain platform rendering and behavior, so pixel-identical
native/browser form chrome is not promised.

Native clipboard integration and an accessibility tree remain unsupported.
Caret placement is bounded presentation, not a full platform text editor; bidi
visual cursor navigation and multiline selection highlighting remain limited.
Scripted committed text tests do not establish compatibility with every OS IME.
Mobile touch can activate non-text widgets through the shared adapter; mobile
software-keyboard entry remains outside the current host contract.

## Verification

```sh
python3 scripts/check-ui-vfx.py --output test-results/ui-vfx-new
```

This creates fixtures, not a new game. It checks real browser controls and
WebGPU/WebGL painting, native desktop controls, saves/relaunch and exact native/
Wasm replay. It also checks the [combined effects preview](effects-preview.md).
Use an unlocked Mac for desktop presentation. `--headless` omits native device
execution; `--skip-build` requires current matching artifacts. Reports retain
source/artifact identities, screenshots, complete comparison evidence and limits.

[Recorded acceptance](ui-vfx-acceptance.json) covers macOS and both browser
backends. The shared mobile host also passes the existing Arena touch-control
fixture on iOS Simulator and Android emulator: touch input, suspension/resume,
save/relaunch and exact complete Wasm replay. This regression does not establish
all new widget/image/shaping behavior on mobile or physical-phone performance.
