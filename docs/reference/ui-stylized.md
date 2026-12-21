# Stylized pixel UI contract

Status: **approved contract; presentation primitives and collection interactions implemented**.
Part F's structural sources, collection buttons, live-price updates and activation
handling are available through the [current collection API](ui-collections.md).
Parts A–E and their collection presentation extensions are implemented in shared
Rust and the browser/native adapters. Device acceptance evidence is recorded
separately from schema availability. [Implementation status](../history/implementation-status.md)
is authoritative; approved design fields are not automatically accepted by the
runtime. The original package breakdown remains below to document ownership and order.
Companion designs: [pixel presentation](../architecture/pixel-presentation.md) (integer fit `k`,
UI pixel size decision 2) and [mobile hosts](../architecture/mobile-hosts.md) (device-scale UI
rasterization, aliased fonts). A change to a schema, bound or state class here
after sign-off needs a new review.

Motivating example: a portrait pixel-art game shows its world at 270×480 internal
pixels ×4 and wants a UI drawn on the same grid: chunky buttons whose face drops
into a darker lip when pressed while the finger's hit box stays put, a face that
breathes up one pixel when something needs attention, labels with a one-pixel ink
outline or a light deboss line, a pixel font drawn 1:1, popups that land with a
small overshoot, and a scrolling list of 40 rows that each hold their own buy
button whose cost text changes every few ticks. Before this work, the engine could recolour a pressed button and ease without
overshoot, but lacked the shared presentation controls below. Collection rows
also lacked buttons, and text changes cancelled their gestures.

## Implemented primitives and their original gaps

| Need                                            | Before this work                                                                                                 | Implemented contract                                                                                                                                                                                       |
| ----------------------------------------------- | ---------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Pressed, disabled, selected and attention looks | Theme state rules carry colour, background and border paint only; hover/press/focus are device observations      | **A.** State-bound nine-slice face images, a face offset and inset per state over a static base image, game-owned `selected` and `attention` flags, a transient `released` state; hit geometry never moves |
| Animated UI movement                            | `ui.position` is rejected on layout-owned rectangles                                                             | **A.** `engine.ui_motion@1` offset, a registered tween/sequence target                                                                                                                                     |
| Overshoot and spring curves                     | `linear`, `step`, `ease_in`, `ease_out`, `smooth_step`; interpolation weights limited to 0..1                    | **B.** `back_in`, `back_out`, `back_in_out`, `spring`, evaluated exactly on native and Wasm; overshoot clamped to the target's bounds                                                                      |
| Outlined and debossed labels                    | Size, colour, bold, italic, underline                                                                            | **C.** `text_outline` and `text_shadow` style paint, defined as offset copies                                                                                                                              |
| Pixel fonts                                     | OpenType outlines only, anti-aliased                                                                             | **D.** `engine.ui_bitmap_font@1` atlas fonts with integer metrics, drawn 1:1                                                                                                                               |
| UI on the world's pixel grid                    | Layout in CSS pixels / points; a raster divisor only scales the paint                                            | **E.** Opt-in `engine.ui_grid@1`: layout, hit testing and painting in integer UI pixels, one UI pixel = `d` device pixels                                                                                  |
| Rows with buttons, live row text                | Cells hold label, secondary text, badge, image; selection is the only action; any source change cancels gestures | **F.** Cell buttons with their own faces and activation events; a source split so presentation updates cancel nothing                                                                                      |

## Conventions

Every schema below states its bounds, its save and parity class, owner crate,
asset and entity references and verification route, with the classes of
[pixel presentation](../architecture/pixel-presentation.md#contract-conventions):
**A** authored or simulation data (checkpoints, exact native/Wasm comparison),
**S** content-addressed asset, **D** device or presentation state (never saved,
never compared), **E** evidence. Unknown fields are rejected. Every new field has
a default and is skipped when it equals the default, so scenes, saves, catalog
reports and layout reports that use none of this serialize byte-identically to
today. The single deliberate exception is the collection source hash (part F).

Lengths are in **layout units**: CSS pixels / logical points as today, or UI
pixels in a grid scene (part E). Device-observed state (hover, focus, press,
release timing, touch gestures, raster scale) is class D everywhere: it selects
among pre-resolved paint, it never enters input messages, checkpoints or layout
reports, and it never moves a hit rectangle. Everything a game writes (flags,
offsets, presentation text) is class A and resolved in shared Rust, so native and
Wasm layout reports stay byte-identical.

## A. Per-state faces

### Model

A styled element paints in two layers:

- **Base layer**: its `engine.ui_image@1`, if any, at the element's rectangle. It
  never moves with the element's own state. A pixel button's base image is its
  lip: the dark silhouette and ink outline that the face sits on.
- **Face layer**: the element's background and border paint, its state's
  `face_image`, its text, and the paint of all its UI descendants. The face rect is
  the element's rectangle shrunk by `face_inset` (top/right/bottom/left; negative
  grows it) and moved by `face_offset`.

Pressing moves the face (and the label and icons on it) down into the lip; the
hit rectangle, focus geometry, layout and every input mapping stay where they
are. Face paint may extend past the element's own rectangle (a squash that grows
one pixel each side): it is clipped by the ancestors' clips and the viewport
(`paint_clip`), not by the element's own rectangle. Hits keep using `clip`.

### States

| State       | Kind   | Owner                                                            | Selected when                                             |
| ----------- | ------ | ---------------------------------------------------------------- | --------------------------------------------------------- |
| `disabled`  | game   | `engine.ui_style@1.disabled` (exists) or the widget's `disabled` | the flag is set                                           |
| `selected`  | game   | new `engine.ui_style@1.selected`                                 | the flag is set (a current tab, a chosen option)          |
| `attention` | game   | new `engine.ui_style@1.attention`                                | the flag is set (the one ready thing the game points at)  |
| `pressed`   | device | host                                                             | a pointer, touch or key holds the element (exists)        |
| `released`  | device | host                                                             | for `release_ms` after a press ends with activation (new) |
| `focused`   | device | host                                                             | keyboard/gamepad focus (exists)                           |
| `hover`     | device | host                                                             | a mouse is over it (exists)                               |

Game states are resolved in Rust into the element's **base paint**; device states
then overlay that base exactly as today. Resolution order (each `⊕` replaces only
the fields the right side sets):

1. `rule` = theme style ⊕ local overrides (unchanged).
2. `normal` = the element's own UI colours ⊕ `rule.normal` (unchanged).
3. `base` = `normal` ⊕ `rule.attention` if `attention` ⊕ `rule.selected` if `selected`.
4. Device variants: `hover` = `base ⊕ rule.hover`, `focused` = `base ⊕ rule.focused`,
   `pressed` = `base ⊕ rule.pressed`, `released` = `base ⊕ rule.released`,
   `disabled_paint` = `base ⊕ rule.disabled`.
5. The report's `normal` is `base`.

Adapters keep one exclusive pick: disabled > pressed > released > focused > hover

> normal. With neither game flag set and no `released` rule, steps 3–5 give exactly
> today's report. A focused, selected tab therefore keeps its selected face and adds
> the focus ring; a pressed attention button shows its pressed face.

`released` is the overshoot after a press: the host shows it for `release_ms`
(1–500 ms of presentation time, the clock tooltips already use) after a pointer,
touch or key press ends **with activation** on the element; a cancelled press
returns straight to the state below it. Pressing again ends it at once. It is
class D: hosts with a content-keyed raster cache include its deadline in the key.
A press shows its face on the first painted frame after the press; there is no
tween on device-observed state changes (a face that lags the finger feels
broken, and a presentation-time tween would need its own clock on both adapters).
Discrete faces plus `released` express the press–hold–overshoot–settle cycle.

### Schema

`engine.ui_style@1` (class A, owner `engine_features::ui_visual`):

```json
{
  "theme": "d6000000-0000-4000-8000-000000000090",
  "name": "buy",
  "overrides": {},
  "disabled": false,
  "selected": false,
  "attention": false
}
```

`selected` and `attention` are booleans, default false, skipped when false. Games
write them like `disabled`; they are not interpolated.

`UiStyleRule` (inside `engine.ui_theme@1.styles.*` and `engine.ui_style@1.overrides`)
gains three paint rules and one number:

| Field                               | Bound                                      | Default |
| ----------------------------------- | ------------------------------------------ | ------- |
| `selected`, `attention`, `released` | `UiPaint` objects like `normal`            | empty   |
| `release_ms`                        | integer 0–500; 0 means no `released` state | 0       |

`UiPaint` (every state rule) gains:

| Field                         | Type and bound                                                                                                                  | Meaning                                                                                                           |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| `face_image`                  | a complete [`UiImage`](ui-visuals.md#images-and-nine-slice-panels) value (texture, size, source, insets, tint), same validation | the face's nine-slice for this state, painted at the face rect above the background and below text                |
| `face_offset`                 | `[x, y]`, each −64..64 layout units                                                                                             | moves the face layer                                                                                              |
| `face_inset`                  | `[top, right, bottom, left]`, each −64..64                                                                                      | shrinks (positive) or grows (negative) the face rect; a face whose width or height is not positive paints nothing |
| `text_outline`, `text_shadow` | part C                                                                                                                          | text effects                                                                                                      |

Fields are `null`/absent when unset; overlay replaces a field as a whole.
`release_ms` also preserves presence in overrides: an explicit zero disables a
theme's released state and survives serialization, while an omitted duration
inherits it. A state
that wants no face image while `normal` has one sets a fully transparent tint.
Typed form widgets keep today's rule: a `face_image` resolved for a typed widget
is rejected like an image attached to it (build toggles that need art as buttons
with `selected`).

Asset references: `face_image.texture` is a declared texture reference at
`styles/*/{normal,hover,pressed,focused,disabled,selected,attention,released}/face_image/texture`
of `engine.ui_theme@1` (object values, at most 64) and the same eight paths under
`overrides` of `engine.ui_style@1`, all optional segments. Face images join
`ui_texture_ids`, candidate admission on both adapters and the shared 128-texture
/ 32 MiB decoded budget, including states never shown (a `released` image is
admitted with the candidate, not on first release).

### Motion offset

Responsive layout owns UI rectangles, so `ui.position` cannot animate them. A new
component gives layout-owned UI a game-driven translation:

```json
{ "offset": [0, -6] }
```

`engine.ui_motion@1` (class A, owner `engine_features::ui_motion`, requires
`engine.ui@1`): `offset` each −4096..4096 layout units, default `[0, 0]`. It is
registered as sequence/tween target `ui.offset` (vec2, bounds ±4096, write path
`/offset`). After layout, each element's rectangle, clip, text and glyph
positions, collection cells and its descendants' geometry move by the sum of the
offsets of the element and its UI ancestors. Because the offset is simulation
state, the move applies to hit testing, focus geometry, popup anchoring and
virtual-control mapping too, identically on both runtimes: what moves is where it
is tapped. Scroll extents, intrinsic sizes and layout diagnostics are computed
before motion. Use it for entrances, exits, toasts and glints, and keep it at
`[0, 0]` at rest; a resting offset is a layout bug, not a style.

### Report

`UiResolvedElement` gains, all skipped when absent or default:

- `visual.released` (`UiPaint`) and `visual.release_ms`, present when the rule
  declares a released state;
- the face fields inside each `UiPaint` variant of `visual`;
- `face_chain`: the IDs of the element's strict UI ancestors whose visual has any
  face geometry (a `face_image`, or a nonzero `face_offset` or `face_inset` in any
  variant), outermost first, at most 32;
- `paint_clip`: the ancestors' clip intersected with the viewport, present when the
  element has face geometry, text effects or an inherited face chain.

`rect` and `clip` include motion (above). A host paints element E's face layer at
`face_rect(E) = inset(rect, face_inset) + face_offset + Σ face_offset(a)` for `a`
in `face_chain`, where every `face_*` value comes from the variant the host picked
for that element with the exclusive rule above; the base layer omits E's own
term. Nested faces add; insets never propagate to descendants.

### Example

A buy button on a 3-unit lip: the base image is the lip, the face drops two units
and widens one each side when pressed, rises one above rest for 60 ms after release
and breathes up one unit on attention.

```json
"buy": {
  "font_size": 8, "padding": [2, 4, 5, 4], "release_ms": 60,
  "normal":    { "color": [0.11, 0.07, 0.04, 1], "face_inset": [0, 0, 3, 0],
                 "face_image": { "texture": "FACE_ATLAS_SHA256", "size": [128, 64],
                                 "source": [0, 0, 24, 16], "insets": [4, 4, 4, 4] } },
  "pressed":   { "face_offset": [0, 2], "face_inset": [1, -1, 3, -1] },
  "released":  { "face_offset": [0, -1], "face_inset": [0, 1, 3, 1] },
  "attention": { "face_offset": [0, -1],
                 "face_image": { "texture": "FACE_ATLAS_SHA256", "size": [128, 64],
                                 "source": [24, 0, 24, 16], "insets": [4, 4, 4, 4] } },
  "disabled":  { "face_offset": [0, 3], "color": [0.35, 0.3, 0.28, 1],
                 "face_image": { "texture": "FACE_ATLAS_SHA256", "size": [128, 64],
                                 "source": [48, 0, 24, 16], "insets": [4, 4, 4, 4] } }
}
```

## B. Overshoot and spring easing

`SequenceEasing` (owner `engine_features::sequence`, used by sequence keys and
runtime tweens) gains four curves. The existing names stay plain strings; the new
curves are objects whose fields default, so `{"back_out": {}}` is the standard
curve:

```json
{ "back_in": { "overshoot": 1.70158 } }
{ "back_out": { "overshoot": 1.70158 } }
{ "back_in_out": { "overshoot": 1.70158 } }
{ "spring": { "oscillations": 2, "damping": 3 } }
```

| Field                | Bound       | Default |
| -------------------- | ----------- | ------- |
| `overshoot` (`s`)    | finite 0–6  | 1.70158 |
| `oscillations` (`n`) | integer 1–8 | 2       |
| `damping` (`d`)      | integer 1–8 | 3       |

Class A. Every value is saved exactly as authored or requested.

### Exact evaluation

`sample(t)` returns exactly 0 for `t ≤ 0` and exactly 1 for `t ≥ 1`; otherwise, in
`f32` with only `+ − × ÷` in this order and no fused multiply-add:

- `back_in(t) = t·t·((s+1)·t − s)`
- `back_out(t) = 1 + u·u·((s+1)·u + s)` with `u = t − 1`
- `back_in_out(t) = 0.5·back_in(2t)` for `t < 0.5`, else `0.5 + 0.5·back_out(2t − 1)`
- `spring(t) = 1 − e·libm::cosf(w·t)` with `e = (1−t)` multiplied by itself `d`
  times in a loop (starting from 1) and `w = π·(n + 0.5)` (`core::f32::consts::PI`)

`libm` is the workspace's pinned pure-Rust `libm` (=0.2.16), so the bits are equal
on every native target and Wasm. `f32::cos`, `powi`, `powf` and `mul_add` are
forbidden in these paths (platform libm and LLVM intrinsics differ by ULPs).
Peak overshoot of `back_out` is `4s³ / 27(s+1)²`: 10% at 1.70158, 25% at 3,
38% at 4, 51% at 5, 65% at 6. `spring` crosses the end value `n` times before
settling with zero velocity at `t = 1`; with `n = 1` it peaks 39/18/9/5% above for
`d` = 1/2/3/4, and with `n = 2, d = 2` it goes 39% over then 6% under.

### Weights outside 0..1

The new curves return factors in −0.66..2. Sampling uses a new
`SequenceValue::interpolate_eased(other, factor)` that accepts `factor` in −1..2:
for factors inside 0..1 it is bit-identical to `interpolate`; outside, it
extrapolates (`a + (b − a)·factor`, quaternions by the same shortest-arc nlerp,
whose length cannot reach zero in this range) and then clamps each component to
the target descriptor's registered bounds and to ±100000 before the existing
target validation. A colour easing towards 1 therefore flattens at 1 instead of
faulting. `interpolate` keeps its 0..1 contract for track and sequence weights.
Completion still writes the exact end value, and `step` is unchanged.

Device-observed state changes never use these curves (part A). Use them for
`ui.offset`, `ui.color`, `ui.size` on unowned UI, transforms and every other
registered target.

## C. Text outline and shadow

Two `UiPaint` fields, so themes, local styles, state rules and collection
templates all carry them:

```json
"normal": {
  "text_outline": { "color": [0.09, 0.05, 0.1, 1], "width": 1, "shape": "square" },
  "text_shadow":  { "color": [0.55, 0.32, 0.08, 1], "offset": [0, 1] }
}
```

| Field                | Bound                                             | Default  |
| -------------------- | ------------------------------------------------- | -------- |
| `text_outline.width` | integer 0–2 layout units; 0 means none            | 1        |
| `text_outline.shape` | `square` (8-neighbour) or `diamond` (4-neighbour) | `square` |
| `text_shadow.offset` | integers, each −4..4; `[0, 0]` means none         | `[0, 1]` |
| colours              | finite RGBA 0–1                                   | required |

Definition, the same on every painter: the **outline** is the label's glyphs
painted in the outline colour at every integer offset `(dx, dy) ≠ (0, 0)` with
`max(|dx|, |dy|) ≤ width` (square) or `|dx| + |dy| ≤ width` (diamond); the
**shadow** is the fill plus outline shape painted in the shadow colour at
`offset`. Paint order: shadow, outline, fill. With no outline the shadow is the
glyphs alone, which gives a deboss (a light colour one unit down) or a drop. The
glyph colours of the fill are untouched. Effects are paint only: measurement,
wrapping, line count and layout are unchanged; ink may extend `width + |offset|`
units past the text box and is clipped by `paint_clip`. They apply to every text
path: legacy measured text, shaped text, bitmap text (part D) and collection cell
text (part F). Decorations (underline) take effects too.

For aliased and bitmap glyphs the offset copies give exactly the pixel dilation
and drop of hand-drawn pixel text. For anti-aliased glyphs the copies overlap with
ordinary alpha blending; that approximation is accepted and pixels are not a
parity contract. Cost is at most 9 extra glyph paints per label at width 1 and 25
at width 2 (square), inside the existing 8,192-glyph report bound; the native
painter repaints only changed frames once the mobile raster cache exists.

Painters: native calls its existing glyph paint with a translated origin and the
effect colour per copy; the browser uses an 0-blur `text-shadow` list for DOM
text, `<use>` copies of the glyph group for SVG shaped text and offset draws for
canvas bitmap text.

## D. Bitmap fonts

### Font entity

A font entity (no UI rectangle, like `engine.ui_font@1`) carries
`engine.ui_bitmap_font@1` (class A table plus class S atlas, owner
`engine_features::ui_bitmap_font`):

```json
{
  "name": "Pixel Bold",
  "texture": "ATLAS_SHA256",
  "size": [128, 64],
  "line_height": 10,
  "baseline": 8,
  "glyphs": [
    { "char": " ", "source": [0, 0, 0, 0], "offset": [0, 0], "advance": 3 },
    { "char": "A", "source": [0, 0, 6, 7], "offset": [0, -7], "advance": 7 }
  ],
  "kerning": [{ "left": "A", "right": "V", "adjust": -1 }],
  "fallback": "?",
  "license": "SIL Open Font License 1.1 ..."
}
```

| Field             | Bound                                                                                                                                                                                                                                                                      |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `name`            | 1–64 bytes, no control characters                                                                                                                                                                                                                                          |
| `texture`, `size` | an immutable PNG texture hash and its actual size, as `UiImage` (1–4096 per side, ≤ 4 Mi pixels); a declared texture reference; counts in the UI 128-texture / 32 MiB budget                                                                                               |
| `line_height`     | integer 1–256 font pixels                                                                                                                                                                                                                                                  |
| `baseline`        | integer 0–`line_height`, from the line top                                                                                                                                                                                                                                 |
| `glyphs`          | 1–1,024 entries sorted by `char`, unique; `char` exactly one Unicode scalar, not a control character; `source` inside the atlas (`[x, y, 0, 0]` for an empty glyph); `offset` each −256..256 from the pen at the baseline to the glyph's top-left; `advance` integer 0–256 |
| `kerning`         | at most 4,096 unique pairs of glyph chars, `adjust` integer −16..16                                                                                                                                                                                                        |
| `fallback`        | a char present in `glyphs`                                                                                                                                                                                                                                                 |
| `license`         | nonempty, at most 64 KiB, kept with exports like `engine.ui_font@1`                                                                                                                                                                                                        |

Glyph pixels are the atlas's RGBA multiplied by the text colour, so a white atlas
takes the span colour and a painted atlas keeps its own colours under white.

### Using it

`engine.ui_text@1` gains `bitmap: { "font": "<font entity UUID>", "scale": 1 }`
(`scale` integer 1–8: one font pixel is `scale` layout units). It excludes
`shaping`. With `bitmap`: spans may set colour only (`font_size`, `bold`,
`italic`, `underline` are rejected: pick another font entity for another weight);
`letter_spacing` is an integer number of font pixels; the line pitch is
`ceil(line_height × UiText.line_height)` font pixels; a theme's `font_size` does
not apply. Collection cells use the owner's `bitmap` exactly as they use its
`shaping` today. The font UUID is a declared entity reference.

Layout is integer and shared: a line's width is the sum of `advance + kerning +
letter_spacing` in font pixels × `scale`; word, character and no-wrap modes break
at the same boundaries as legacy text, with no shaping, bidi or synthetic styles
(scripts that need shaping use an outline font). Horizontal and vertical
alignment offsets are `floor((available − used) / 2)` for centre and
`available − used` for end, so every glyph position is an integer number of layout
units from the content origin. Characters without a glyph paint `fallback` and
count in `missing_glyphs`. Bounds are the existing text bounds (8,192 bytes, 256
lines, 8,192 output glyphs per report).

`UiTextReport` gains `bitmap` (skipped when absent):

```json
{
  "font": "e6000000-0000-4000-8000-000000000002",
  "texture": "ATLAS_SHA256",
  "size": [128, 64],
  "scale": 1,
  "glyphs": [{ "source": [0, 0, 6, 7], "position": [4, 3], "color": [1, 1, 1, 1] }]
}
```

Positions are in layout units relative to the element (padding and scroll
applied), like shaped glyphs. `font` in the parent report is
`bitmap:<sha256 of the canonical component>`; plain fragments stay for plain text
and accessibility.

### Drawing 1:1

Painters snap the label's content origin to a whole raster pixel once (round half
up), then draw each glyph's source rectangle with nearest sampling at
`scale × (raster pixels per layout unit)` per font pixel. In a grid scene that
factor is `scale` exactly, so every font pixel is a uniform block. In point layout
with an integer device scale (iOS @2x/@3x, desktop 1x/2x) it is also exact; at a
fractional device scale font pixels differ by one device pixel and the native
painter reports `bitmap_text_nonintegral` in its UI stats (class D). Native blits
from the admitted atlas; the browser draws each bitmap label into its own
device-resolution canvas with smoothing off.

### Preparing a font

`engine ui-bitmap-font --font FONT.ttf --pixel-size N --chars SET --license FILE
--output NEW_DIR` rasterizes a pixel-grid TrueType/CFF font with the engine's
existing `ttf-parser` outlines, sampling pixel centres with the non-zero rule
(coverage 0 or 255), trims each glyph, packs a deterministic atlas and writes
`atlas.png` and `bitmap-font.json` (the component without the texture hash).
`SET` is `latin1`, `latin-ext-a`, `latin1+latin-ext-a` or a UTF-8 file. Glyphs whose
rasterization differs from the outline's coverage at more than 1% of pixels (a
font not designed on an `N`-pixel grid) are reported, not silently accepted.
`scripts/prepare-ui-bitmap-font.py` then imports the atlas through the asset import
operation and writes a guarded transaction request, like `prepare-ui-font.py`.

## E. Integer UI-pixel grid

### Declaring it

At most one entity per scene carries `engine.ui_grid@1` (class A, owner
`engine_features::ui_grid`; no UI rectangle needed):

```json
{ "unit": "world", "divisor": 1, "fallback_points": 1.5 }
```

| Field             | Bound                                              | Default  |
| ----------------- | -------------------------------------------------- | -------- |
| `unit`            | `world`, `world_half` or `divisor`                 | required |
| `divisor`         | integer 1–8 (used by `divisor`)                    | 1        |
| `fallback_points` | 0.5–8 points per UI pixel, used without pixel mode | 1.5      |

The scene's whole UI is then authored in **UI pixels**. One UI pixel is `d` device
pixels, computed by one shared function from the scene's grid, the renderer's
pixel receipt `k` and the device scale:

| `unit`       | pixel mode active          | pixel mode off                                     |
| ------------ | -------------------------- | -------------------------------------------------- |
| `world`      | `d = k`                    | `d = max(1, floor(scale × fallback_points + 0.5))` |
| `world_half` | `d = max(1, floor(k / 2))` | same                                               |
| `divisor`    | `d = min(divisor, k)`      | same                                               |

These are pixel presentation's decision 2 values, so UI pixels equal world pixels
(`world`) or half of them (`world_half`). The grid overrides the package's
`ui_raster` divisor on hosts that have it: a grid scene always rasterizes its UI at
one raster pixel per UI pixel and draws it ×`d` with nearest filtering.

### Layout request and report

`UiLayoutRequest` gains `device` (class D, optional):

```json
{
  "viewport": [390, 844],
  "device": { "surface": [1170, 2532], "scale": 3, "pixel_k": 4, "align": [-1, 0] }
}
```

`surface` is the UI area in device pixels (the safe area), `scale` device pixels
per point (0.5–8), `pixel_k` the receipt's `k` or `null`, `align` the world-pixel
grid origin relative to the UI area's top-left in device pixels. In a grid scene
with `device`, Rust computes `d`; the grid origin `o = align mod d` per axis for
`world` and `world_half` with pixel mode active (UI pixel boundaries then fall on
world pixel boundaries), else 0; and the UI viewport `floor((surface − o) / d)`.
`viewport` is then ignored. Without `device` (authoring queries, `engine
ui-layout`, verification), `viewport` is taken as UI pixels with one point per UI
pixel. Non-grid scenes ignore `device` entirely. The report gains
`grid: { "divisor": d, "viewport": [w, h], "origin": [ox, oy], "points_per_unit": d / scale }`,
absent for non-grid scenes. The Wasm `ui_layout` request, `NativeUi` and
`ui-layout`/`ui-layout-batch` accept the same field.

| Phone (pixel block `min_internal` 240×480) | `k` | `world` viewport | points per UI pixel |
| ------------------------------------------ | --- | ---------------- | ------------------- |
| 1080×1920 @2.625                           | 4   | 270×480          | 1.52                |
| 1170×2532 @3                               | 4   | 292×633          | 1.33                |
| 1320×2868 @3                               | 5   | 264×573          | 1.67                |
| 750×1334 @2                                | 2   | 375×667          | 1.00                |
| 1440×3200 @3.5                             | 6   | 240×533          | 1.71                |

(Viewports before safe-area insets, `align` 0.)

### Solver rules in a grid scene

- Every authored length is a whole number of UI pixels: `px` lengths, rectangles,
  padding, gaps, min/max sizes, row heights, face offsets and insets, text-effect
  widths and offsets, letter spacing. A fractional value is a layout error naming
  the entity and field, not a silent rounding.
- `engine.ui_motion@1.offset` is a sampled translation rather than a layout
  length: fractional tween samples are retained in checkpoints, and are snapped
  only when producing geometry.
- The solver computes as today, then snaps every element's edges (after motion)
  to integers with `floor(v + 0.5)`; widths and heights are differences of snapped
  edges, so siblings share edges with no gaps. Clips, hit testing, collection cells
  and reported scroll offsets use the snapped values. Saved scroll anchors keep
  their fractional offsets; only the reported scroll is rounded.
- Bitmap text lands on whole UI pixels (part D). Outline fonts keep fractional
  glyph positions; the aliased raster mode snaps their baselines when painting.
- The small hit-target diagnostic converts its 44×32-point threshold to
  `ceil(44 / points_per_unit) × ceil(32 / points_per_unit)` UI pixels.
- Gesture constants (8-unit slop and drag thresholds, inertia speeds) stay in
  layout units: 8 UI pixels is 8–14 points on the phones above.

### Hosts

Hosts pass `device` and keep sending pointer and touch positions in points;
`NativeUi` and the browser adapter convert them to UI pixels as
`(p × scale − o) / d` before hit testing, so the touch API is unchanged. Native
hosts paint the UI at the UI viewport size (one raster pixel per UI pixel) and draw
it ×`d` at the UI area origin + `o` with nearest filtering. The browser places
each node at `(o + x·d) / devicePixelRatio` CSS pixels with `image-rendering:
pixelated`. `engine verify` and `verification.json` take grid viewports as device
facts: `{"surface": [1170, 2532], "scale": 3, "pixel_k": 4}` per case (copy `k`
from the integer-fit table); a grid scene without them fails verification
explicitly.

The desktop window and the browser player pass the renderer's pixel receipt
(`capabilities_json().pixel`): when `active`, `pixel_k` is the receipt's `k` and
`align` its `origin`, otherwise `pixel_k` is null and `align` `[0, 0]`. The receipt has
a fit only after a frame was drawn with the current pipeline and surface, so each host
reads it once after the first frame following creation, a resize, a scene swap or a
pipeline prepare, never per frame. The browser receipt counts `k` and `origin` in canvas
backing-store pixels, so the grid uses it only while the backing store equals the UI
device surface (layer size × `devicePixelRatio`) and otherwise keeps the scale fallback. A desktop surface above 4096 px per side or 8 Mi
pixels is not expanded ×`d` on the CPU: the window uploads the unexpanded UI-viewport
raster (nearest-filtered, so the origin offset is lost; at `d` = 1 that raster is the
whole surface, so it is first nearest-subsampled by the smallest integer factor that
fits the overlay limits), reports
`grid_frame_oversized` in the UI stats and warns once on stderr instead of exiting.
`NativeUi::ime_position` returns points in a grid scene, and `take_input` keeps the
device facts of the last paint. Exact ×`d` on large surfaces and the mobile hosts stay
with [mobile hosts](../architecture/mobile-hosts.md).

This amends one line of [mobile hosts](../architecture/mobile-hosts.md#device-scale-ui-rasterization)
("layout stays in logical points"): grid scenes lay out in UI pixels, and browser,
desktop and mobile layout stay identical because every host passes the same
`device` facts to the same solver.

## F. Collection rows with buttons and stable sources

**Implemented subset:** structural identity, presentation updates, bounded row
buttons, activation delivery, pointer/touch/keyboard input and existing
normal/pressed/focused/disabled paint are implemented. See the current
[collection API](ui-collections.md#collection-buttons-and-live-prices). The face,
selected/attention/released and pixel/text extensions below use the same shared
paint and text contracts as ordinary UI elements.

### Structure and presentation

A collection's identity splits in two:

- **Structure**: item IDs and their order, item `disabled` flags, `columns`,
  `row_height`, `max_selected` and the button template's IDs and geometry, including
  template spacing (`style.gap`). Its hash
  is the `source` that saved values, device drafts, gestures, drag events and
  activations pin. Changing it behaves exactly as today.
- **Presentation**: labels, `presentation.items` (secondary, badge, image,
  per-item buttons) and styles other than template spacing. It is validated and saved with the widget but
  pinned by nothing.

`update_ui_collection_presentation(widget, labels, presentation) -> UiWidget`
prepares a widget whose structure hash is unchanged (it refuses a change that
would alter structure) and does not touch the widget's value or its revision.
Publish it with the same candidate or scheduled-system rules as
`replace_ui_collection`. A presentation update therefore cancels nothing: touch
scrolling and inertia, a captured cell or button press, an item drag, queued
selection and scroll edits and queued activations all continue.
`replace_ui_collection` and `replace_ui_collection_items` keep today's behaviour.
This is the one deliberate byte change of the design: every collection's `source`
hash changes value (labels and presentation leave it), so retained collection
acceptance hashes are re-recorded and exact saves holding collection values do not
restore across this build (they never do across catalog changes).

`max_selected` may now be 0: taps then focus but never select (rows that act only
through their buttons).

### Cell buttons

The template declares up to three buttons:

```json
"presentation": {
  "buttons": [ { "id": "buy", "width": 64, "inset": [3, 4, 3, 0], "style": { "...": "UiStyleRule with faces" } } ],
  "items": {
    "farm": { "secondary": "×149 · +1.30 Qa/s",
              "buttons": { "buy": { "label": "182 T", "image": { "...": "UiImage" },
                                     "badge": "×2", "attention": true } } }
  }
}
```

| Field                   | Bound                                                                                                                     |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| `buttons`               | 0–3 template entries, unique `id` (1–32 bytes `[a-z0-9_.-]`)                                                              |
| `width`                 | 8–512 layout units                                                                                                        |
| `inset`                 | top/right/bottom/left, each 0–256; the button keeps a positive size                                                       |
| `style`                 | a `UiStyleRule` (parts A and C), resolved over the owner's theme                                                          |
| per item `buttons.<id>` | `label` ≤ 64 bytes, `image` (`UiImage`, a leading icon), `badge` ≤ 32 bytes, `disabled`, `selected`, `attention` booleans |

A button exists on an item only when the item has an entry for it. Buttons sit at
the cell's trailing edge, the first declared outermost, `width` wide, the cell's
height minus `inset`, separated by the template style's `gap`; the badge and label
areas shrink to their left. Button images count in the collection's image
declarations and the shared budget; all button text counts in the 1 MiB
presentation budget and the 32,768-glyph visible-cell bound.

Each visible cell's report gains `buttons`: `id`, cell-local `rect`, the resolved
`visual` (game states from the item entry, part A), the measured label, the
image's slices and the badge. Hosts pick the device variant per
`(owner, item ID, button ID)`, never per cell slot, so recycling a slot never
moves a pressed face to another item.

### Input

- A press on an enabled button captures `(owner, incarnation, item ID, button ID,
structure hash)` and shows its pressed face at once. Releasing over the same
  button before the gesture becomes a scroll queues an **activation**; a
  `released` face follows.
- Touch: moving 8 units before release turns the gesture into a scroll and cancels
  the press without activation. A hold never starts an item drag from a button;
  releasing after a hold still activates. Mouse: leaving the button cancels.
- A press on a disabled button is absorbed: no selection, drag or activation
  (moving still scrolls).
- A press outside the buttons keeps today's cell behaviour.
- Keyboard and gamepad: with an item focused, Right and Left move a transient
  button focus inside it; Enter or Space activates the focused button, or acts on
  the item as today when no button is focused. Button focus is class D.

The shared `ui_collection_touch_transition` decides tap, scroll and hold for
buttons as for cells: its observation names the target as a cell or a button.

### Activation

An activation is a UI input message `{owner, owner_generation, source, item,
button}`. `features.ui_widgets` admits it at the fixed tick when the owner
incarnation and structure hash match and, in the **current** presentation, the
item exists and is enabled, the button entry exists and is not disabled, and the
owner is visible, interactive and inside the active modal scope. It does not check
the value revision, so scrolling or a selection between press and tick does not
cancel it. Admitted activations append to the `UiCollectionEvents` resource
(class A, `{tick, events: [{owner, owner_generation, item, button, source}]}`,
at most 32 per tick, current-tick delivery like `UiDragEvents`); rejected ones
are dropped like stale widget edits. Systems read it after
`features.ui_widgets`. Saves keep the frame for exact replay; restore never
resamples it.

Selected cells use the template's `selected` rule when it declares one, otherwise
today's mapping to `pressed`.

## Contract changes

All of these change the registered catalog and need the developer's approval
before merge (PLAN §9 step 5).

| Change                                                                                                                                                                              | Class | Part | Package |
| ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----- | ---- | ------- |
| `engine.ui_style@1`: `selected`, `attention`                                                                                                                                        | A     | A    | EN-3    |
| `UiStyleRule`: `selected`, `attention`, `released`, `release_ms`; `UiPaint`: `face_image`, `face_offset`, `face_inset`; new theme/style texture references                          | A, S  | A    | EN-3    |
| New `engine.ui_motion@1` and target `ui.offset`; motion applies to geometry and hits                                                                                                | A     | A    | EN-3    |
| Layout report: `visual.released`, `release_ms`, face fields, `face_chain`, `paint_clip`                                                                                             | E     | A    | EN-3    |
| `SequenceEasing`: `back_in`, `back_out`, `back_in_out`, `spring`; `interpolate_eased`; `engine.runtime_tween_contract@1` text                                                       | A     | B    | EN-3    |
| `UiPaint`: `text_outline`, `text_shadow`                                                                                                                                            | A     | C    | EN-3    |
| New `engine.ui_bitmap_font@1`; `engine.ui_text@1.bitmap`; `UiTextReport.bitmap`; `engine ui-bitmap-font`                                                                            | A, S  | D    | EN-4    |
| New `engine.ui_grid@1`; `UiLayoutRequest.device`; report `grid`; grid validation and snapping; diagnostic threshold in points; `verification.json` grid cases                       | A, D  | E    | EN-4    |
| Collection `source` = structure hash; `update_ui_collection_presentation`; `max_selected: 0`; `presentation.buttons` and per-item buttons; activation message; `UiCollectionEvents` | A     | F    | EN-5    |
| Amendment to `mobile-hosts.md` "layout stays in logical points" (grid scenes)                                                                                                       | —     | E    | EN-4    |

## Verification

- **Unit (owner crates):** every bound above; the state-resolution table including
  "no flags, no released rule gives today's report"; face chain and paint clip;
  motion moves hits and clips; easing golden bits for each curve at `t = k/64`
  (committed table, asserted on native and in the Wasm conformance build);
  `interpolate_eased` equals `interpolate` inside 0..1 and clamps outside; text
  effect offsets per shape and width; bitmap layout widths, wrapping, alignment
  offsets, kerning, fallback; grid divisor table, origin alignment, snapping with
  shared edges, fractional-length errors; structure versus presentation hashes;
  activation admission cases (stale structure, disabled at the tick, removed
  button, hidden owner, modal scope).
- **Simulation parity (AGENTS.md route):** native CLI and Wasm rebuilt together;
  `node scripts/check-ui-conformance.mjs` (complete layout reports including faces,
  grid and bitmap text), `verify_runtime_tweens.mjs` and `verify_sequence.mjs`
  extended with `back_out` and `spring` and a save/restore mid-overshoot,
  `check-ui-collections.mjs` extended with presentation updates during a captured
  press, a drag and inertia, and button activations.
- **Browser:** `npm run test:host` (state pick, released timing, face transforms,
  text-shadow lists, bitmap canvas, grid placement); `check-ui-vfx-browser.mjs` /
  `check-ui-browser.mjs` / `check-ui-collections-browser.mjs` on WebGPU and WebGL2
  with screenshots of pressed, released, attention, disabled, outlined text,
  bitmap text at grid scale and a row button press during a source update.
- **Native:** `native_ui` tests (face layers and offsets, effects pixels, bitmap
  blocks uniform at integer scale, grid touch mapping), native-feature Clippy and
  `scripts/check-native-player.py`; the mobile route for the grid wiring.

## Packages and order

| Package | Parts   | Shared files, in merge order                                                                                            |
| ------- | ------- | ----------------------------------------------------------------------------------------------------------------------- |
| EN-3    | A, B, C | `ui_visual.rs`, `ui_layout.rs`, `native_ui.rs`, `web/game-host-ui.js`, `web/game-host-ui-images.js`: EN-3 → EN-4 → EN-5 |
| EN-4    | D, E    | after EN-3 on the files above; `ui_collection_presentation.rs` and `web/game-host-widgets.js`: EN-4 → EN-5              |
| EN-5    | F       | last on every shared file                                                                                               |

`native_ui.rs` is also owned by the mobile UI raster package (MH-06). Each EN
package keeps its `native_ui.rs` edits to call sites and puts its logic in its own
module, so whichever of MH-06 and an EN package merges second rebases mechanically.
MH-06 never waits for an EN package. The grid's mobile wiring (`d` from the grid,
UI-viewport raster, ×`d` nearest draw) is done by MH-06 if EN-4 has merged when
MH-06 starts its host work, otherwise by EN-4 after rebasing on MH-06.

## Not in this design

Tweens on device-observed state; stepped (on-twos) time quantization; bounce
curves; per-glyph or per-digit animation inside one label; colour or bitmap emoji;
complex-script bitmap fonts; hold-to-repeat buttons; variable-height collection
cells; nested collections; a grid per UI root (the grid is per scene).
