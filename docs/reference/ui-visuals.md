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
  "tint": [1, 1, 1, 1],
  "overlays": [
    {
      "texture": "ICON_SHA256",
      "size": [64, 64],
      "source": [0, 0, 32, 32],
      "rect": [8, 8, 32, 32],
      "tint": [1, 1, 1, 1]
    }
  ]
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

Optional `overlays` (at most 8 per `engine.ui_image@1`) layer additional icons,
swatches, badges or nine-slice accents onto the same element without adding extra
UI entities. Each overlay supplies `texture`, `size`, `source`, a local CSS-pixel
`rect: [x, y, width, height]` inside the element box, optional nine-slice
`insets`, and optional `tint`. Overlays paint in array order immediately after
the base image and before progress fills, borders and text, and participate in
the same asset dependency, admission and 128-texture / 32 MiB UI texture budgets.

Measured `engine.ui_text@1` supports `vertical_align: "start" | "center" | "end"`
(default `start`). It aligns the complete measured block inside the element's
`engine.ui_layout@1` padding, including shaped glyphs and decorations. Padding
uses top/right/bottom/left order. Horizontal `align` is independent. Overflowing
text retains its leading edge and scroll range; automatic height still follows
measured content. These are shared layout operations, not CSS-only adjustments.

The runtime produces at most nine local rectangles, and both adapters apply
ancestor clipping. Intra-element draw order is consistent across desktop and
browser adapters: `background` → `engine.ui_image@1` → `engine.ui_progress@1`
fill → style border & `engine.ui_style@1` `face_image` → text. Setting `background` on the element therefore acts as an
opaque or tinted interior plate behind a transparent-center nine-slice frame,
while progress fills paint over `engine.ui_image@1` and beneath `face_image` and text
(use `engine.ui_progress@1` `fill_inset` to keep an `engine.ui_image@1` border
visible around the fill, or place the bar frame in `face_image`).
Typed form widgets use a separate image element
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

## Faces, motion and text effects

The [stylized UI contract](ui-stylized.md) defines the complete bounds and report
shapes. `engine.ui_style@1.selected` and `.attention` are saved game flags. The
normal paint overlays attention first, then selected. Hosts select exactly one
resolved device variant: disabled, pressed, released, focused, hover, normal.
`release_ms` (0–500) holds the released variant after an activated press; cancelled
presses do not release. Device deadlines are transient and never enter saves.

Every state paint accepts a complete `face_image`, `face_offset` (`[x,y]`) and
`face_inset` (`[top,right,bottom,left]`), bounded to ±64 layout units. The existing
`engine.ui_image@1` is the stationary base. The state's face contains background,
border, face image and text. Face offsets accumulate through UI ancestors; insets
only alter the element's face. Hit rectangles and focus geometry do not move.
Ancestors and the viewport clip face paint, including ink that extends outside
its own hit rectangle. Every state image, including hidden states, is admitted
with the candidate and participates in the shared texture budget.

For game-owned movement, attach `engine.ui_motion@1` with `offset: [x,y]` in
±4096 layout units and animate the registered `ui.offset` target. Motion happens
after intrinsic measurement, moves descendants, clips and hit geometry, and is
saved exactly. Layout-owned rectangles remain unavailable to `ui.position`.

State paints also accept `text_outline: {color,width,shape}` (integer width 0–2,
`square` or `diamond`) and `text_shadow: {color,offset}` (integer offset ±4).
Painters draw shadow copies, outline copies, then the original glyphs, including
shaped and bitmap text and collection labels. Effects leave measurement,
wrapping and layout unchanged.

## Bitmap fonts and integer UI grids

`engine.ui_bitmap_font@1` declares an immutable atlas, integer glyph metrics and
optional kerning. Its texture counts in the same complete UI budget as images.
Text selects it with `bitmap: {font: FONT_UUID, scale: 1}` (integer scale 1–8),
excluding shaping and synthetic span styles. Color-only spans remain available.
Glyph layout, fallback counts, wrapping and alignment are shared Rust operations;
adapters draw nearest-sampled atlas pixels without system-font substitution.
Native frames containing visible bitmap glyphs select nearest expansion for the
complete UI overlay, preserving uniform blocks at integer device scales. This
also expands smooth fonts and images in that mixed frame with nearest sampling;
frames without bitmap glyphs keep the existing linear overlay filter. Fractional
font-pixel/device-scale combinations report `bitmap_text_nonintegral` in native
UI device statistics and can produce blocks that differ by one device pixel.

Prepare an atlas from an outline font with `engine ui-bitmap-font --font FILE
--pixel-size N --chars latin1 --license FILE --output NEW_DIRECTORY`, then use
`scripts/prepare-ui-bitmap-font.py` to import its atlas and prepare the guarded
font-entity transaction. Retain the generated sampling warnings and attribution.
The preparer emits glyph metrics without kerning pairs; optional integer kerning
pairs can be authored in the resulting font component.
The [bitmap font contract](ui-stylized.md#d-bitmap-fonts) describes exact table
bounds and the available character sets.

At most one scene entity can declare `engine.ui_grid@1`. Choose `unit: "world"`,
`"world_half"` or `"divisor"`, with `divisor` 1–8 and `fallback_points` 0.5–8.
Hosts provide actual `UiLayoutRequest.device` facts: safe-area device surface,
scale, optional world pixel-fit factor and alignment. The shared solver reports
the integer divisor and origin, derives its UI viewport and snaps edges after
motion. Authored lengths must be whole UI pixels; fractional lengths produce
entity/field errors. Without device facts, authoring queries interpret their
viewport directly in UI pixels. Browser, native, desktop capture and both mobile
hosts use the same reports and convert point input before hit testing. Grid
frames expand with nearest sampling and retain transparent remainder pixels.
Verification cases for grid scenes must declare device facts explicitly; see
[integer UI grid](ui-stylized.md#e-integer-ui-pixel-grid).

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

Recorded acceptance covers macOS and both browser
backends. The shared mobile host also passes the existing Arena touch-control
fixture on iOS Simulator and Android emulator: touch input, suspension/resume,
save/relaunch and exact complete Wasm replay. This regression does not establish
all new widget/image/shaping behavior on mobile or physical-phone performance.

For typed browser forms that declare face transforms, a fixed hit surface owns
pointer focus and activation while the real platform control paints at the
resolved face rectangle. Keyboard editing, IME and keyboard selection stay on
that control. Toggles, sliders and select pickers forward activation through the
same revision-guarded widget queue. Form faces without a positive painted size
retain their logical hit rectangle and paint nothing.

## Shared geometric masks

Add `engine.ui_mask@1` beside `engine.ui@1`:

```json
{"kind":"ellipse"}
```

Other shapes are `{"kind":"rounded_rect","radius":16}` and
`{"kind":"polygon","points":[[0,0],[1,0],[0.5,1]]}`. Polygon vertices must form a
strictly convex polygon of 3–32 normalized points in either winding order. Radius
is 0–4096 layout units, clamped to half the resolved width/height.

The mask uses its owner's resolved rectangle and intersects the ordinary clip
and every inherited mask, up to eight shapes. Layout descendants inherit it;
a detached popup starts a fresh chain. Scroll and layout movement resample mask
rectangles. Masks clip all paint, pointer hits, captured-pointer cancellation,
drag/drop, collection touch and popup hover. Existing capture ownership and each
control’s leave/cancel policy stay unchanged. Keyboard navigation and layout
allocation retain rectangular bounds. This is geometric clipping, not arbitrary
alpha-texture masking. Edge antialiasing is device-specific.

The resolved `clip_masks` field is shared by browser/native painters and transient
input observations. `UiResolvedElement::contains_point` and `UiResolvedMask::contains`
provide Rust predicates; browser captured pointers call `ui_mask_hit` in Wasm.
Transport observations validate mask bounds before use. Saves retain authored
shapes; device geometry and SVG/GPU objects are reconstructed after restore.

For live camera images in UI, see [interactive viewports](render-textures.md#interactive-ui-viewports).
