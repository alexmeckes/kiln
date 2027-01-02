# Responsive authored UI

UI rectangles, clipping, scroll bounds, focus order and virtual control mapping
are resolved in Rust. The browser applies that report to DOM nodes and collects
device input. Native tools and Wasm therefore share the same layout and action
semantics; JavaScript does not reimplement the solver.

Live queries borrow component values and entity IDs for one immutable observation through
`resolve_world_ui_layout` and `map_world_ui_input`. Authored Scene queries use
the same algorithms and validators. The browser still requests a fresh report
on every render, including when ticks repeat; it only skips DOM writes whose
values are unchanged. Resize, scrolling, restore and runtime replacement do not
depend on a tick-based cache.

Each live layout query scans the world once for UI membership, then uses those
IDs for popup validation, layout, masks, viewports and focus. Authored layout
still inspects non-UI entities for misplaced declarations. To measure warm
layout and input allocations on the controls fixture, with and without 512
unrelated entities, run
`cargo run --locked -p engine_features --example live_ui_query_allocations`.

The geometry pass owns measured text until the resolver moves it into the final
report and applies padding, alignment and scrolling. Each node is published once
per observation; popup placement rebuilds its detached geometry before publication.
This avoids copying scalar fragments and shaped/bitmap glyph arrays. Every new
query rebuilds its own temporary geometry, so querying never consumes saved state.
Internal child-rectangle lists borrow entity IDs from that observation's tree.
Wrapped flow lines are contiguous slices of the ordered child list; sorting still
uses `(order, UUID)` and the public report owns all of its IDs. No borrowed tree
data survives the query.

The tree orders its parent/child edges once, so roots (including detached popups)
and each sibling list use the same layout order and UUID tie-breaker. Ancestry
validation reuses one bounded list of borrowed IDs for the query. Run
`cargo run --locked -p engine_features --example workshop_layout_allocations`
to measure the authored HUD, a 256-element wide tree and a 32-level chain.

`engine.ui@1` still supplies text, resource binding, color, font, anchor and the
legacy rectangle. Existing scenes without a layout component retain that layout.
`engine.ui_state@1` supplies current bound text and visibility. Layout and device
observations do not change checkpoints, gameplay state or save identity.

[Typed controls and localization](ui-controls.md) extend this layout with text
entry, toggles, sliders and selections. Their accepted values and explicit locale
selection are checkpointed simulation state. Device edits enter as ordered input
messages with the observed value revision; querying layout remains read-only.

[World-space roots](#world-space-roots) follow explicit entity targets through the render camera; [progress fills](#progress-fills) display authored or resource-bound numbers. Both use read-only layout reports.

[Images, nine-slice panels and reusable themes](ui-visuals.md) add shared visual
styles and native typed-widget painting. State paints leave hit geometry stable.

[Interactive UI composition](../guides/interactive-ui.md) connects styles, actions, timers,
modal focus and saved tweens in the existing Workshop example.

[Shared drag and drop](ui-drag.md) adds typed sources/targets, shared pointer
recognition and revision-guarded fixed-tick delivery. Game plugins own drop effects.

[Anchored popups and tooltips](ui-popups.md) share placement, viewport edge handling
and delayed hover/focus activation in Rust. Tooltips are passive presentation;
manual popup controls use ordinary authored visibility and the anchor’s focus scope.

[Virtualized collections](ui-collections.md) keep large lists/grids within a bounded
visible cell pool, with saved selection and scroll anchors identified by item ID.

## Layout contract

Add `engine.ui_layout@1` to a UI entity. Its `parent` is another UI UUID, independent
of the transform hierarchy. A parent must itself have `engine.ui@1`. Cycles,
missing parents, depth above 32 and more than 1,024 UI elements are rejected.

Prefab capture defaults to transform descendants. Use `hierarchy: "ui"` on the
existing guarded `capture` operation to include the complete UI subtree and its
transform descendants. Explicit roots must have `engine.ui@1`. An explicitly
selected root detaches from an external UI parent; other external references still
reject rather than being silently severed. Instantiation and rebase remap internal
UI parent UUIDs through the existing declared-reference machinery. See
[UI subtree capture](prefab-composition.md#ui-subtree-capture).

```json
{
  "parent": null,
  "order": 0,
  "direction": "column",
  "width": { "kind": "percent", "value": 100 },
  "height": { "kind": "px", "value": 160 },
  "min_size": [0, 0],
  "max_size": [640, 32768],
  "padding": [12, 12, 12, 12],
  "gap": 8,
  "align": "stretch",
  "justify": "start",
  "overflow": "scroll"
}
```

- `direction` is `overlay`, `row`, `column` or `grid`. Children sort by `order`, then UUID.
- Width and height use `px`, `percent` (0–100), `fill` (positive weight), or
  `auto` (`value:0`). Auto measures both optional rich text and child containers.
  Auto width uses natural unwrapped content width; auto height measures content at
  its resolved inner width, including wrapped text and flow/grid rows. Padding
  participates in both dimensions; an empty auto container measures its padding.
  Missing lengths use the legacy rectangle size, except cross-axis stretch in flow.
- Padding is top/right/bottom/left. `align` is start/center/end/stretch;
  `justify` is start/center/end/space_between.
- Root anchors retain their legacy meaning. Overlay children anchor inside the
  parent's padded area. Flow children use rectangle x/y as offsets: use zero for
  ordinary row or column children.
- `overflow` is visible/clip/scroll. Hidden entities retain layout space and hide
  descendants. Scroll offsets clamp to the available content extent.
- Row/column `wrap:true` starts another line when the next child's basis will not
  fit. Fill children use their minimum as a basis and divide each line's remainder.
  Wrapped lines size each line to its children's measured cross extent (with
  `align:"stretch"` on a wrapped horizontal row stretching `auto` and unstated-height
  children to their own line's tallest sibling rather than the whole container).
  `gap` separates both children and lines.
- Grid `columns:[1,2,1]` defines 1–32 positive fractional column weights. Children
  fill cells in order, with each row as high as its tallest measured child. Gap,
  padding, min/max sizes, alignment and overflow remain explicit; no cell spans.

There are no automatic breakpoints. Changing a box does not reduce its font size.
Inspect and capture narrow and short viewports before claiming that a HUD fits.

## Intrinsic container sizing

Use an explicit width with `height: {"kind":"auto","value":0}` for a panel that
grows with wrapped labels. Nested auto containers measure their children before
placement. Row natural widths sum child widths and gaps; column and overlay widths
use the largest child extent. Grid widths respect authored fractional column
weights. Content sizes include positive trailing offsets and padding, then apply
min/max constraints. Text and children share the same content region; their
extents combine by maximum rather than stacking text implicitly above children.

Hidden children still occupy space. Scroll containers retain their authored or
clamped viewport while the measured content determines their scroll range. Layout
queries remain read-only: they neither advance animation/gameplay nor write UI
sizes into authored data or saves.

Circular sizing is rejected explicitly rather than solved by repeated guesses.
Horizontal rows (`direction:"row"`) with `height:{"kind":"auto","value":0}` and
`align:"stretch"` resolve in two passes: each child's natural (`auto` or unstated)
height is measured first, the row (or wrapped line) takes the maximum cross height,
and then `auto` and unstated-height children stretch to that height within their
own `min_size`/`max_size` bounds (explicit `px` child heights keep their fixed size).
Other parent-dependent lengths on an auto axis—such as `percent` or `fill` children
on any auto axis, or stretched/unstated widths inside an auto-width column—remain
invalid. Wrapped columns require non-auto width and height; wrapped rows can use
auto height at a definite width. Overlay intrinsic measurement uses natural
child sizes; anchoring and alignment apply afterward and may produce overflow.
Existing geometry/overflow reports remain the source of truth.

The intrinsic UI acceptance record covers public
subtree capture/instantiation, native/Wasm layout, locale save restoration and
WebGPU/WebGL browser geometry. Repeat with the commands in the
[scripts guide](../../scripts/README.md).

## Measured and rich text

Use `UiText.vertical_align` (`start`, `center`, `end`) to position the measured
block within `UiLayout.padding`; `align` controls horizontal alignment. Overflow
keeps its leading edge reachable. Image tint and alpha are separate from text
paint; see [UI visuals](ui-visuals.md).

Add `engine.ui_text@1` to opt into shared Rust font metrics and text layout. Plain
legacy UI remains unchanged. Empty `spans` measure current bound `engine.ui_state@1`
text, falling back to authored `engine.ui@1` text. Explicit spans replace plain
text and cannot coexist with a top-level `engine.ui@1` `binding`, but individual
spans may carry their own optional `binding: {"resource": "...", "pointer": "/...", "format": "{value}"}`
so mixed-style rich text can bind live resource values per span (using each
span's authored `text` as the offline scene-preview fallback).

```json
{
  "spans": [
    { "text": "Objective: ", "bold": true },
    {
      "text": "Reach the exit",
      "binding": { "resource": "game.hud@1", "pointer": "/objective", "format": "{value}" },
      "color": [0.3, 0.8, 1, 1],
      "italic": true
    }
  ],
  "wrap": "word",
  "align": "start",
  "line_height": 1.2,
  "letter_spacing": 0,
  "max_lines": 256
}
```

Spans are literal text, never HTML or markup. Up to 128 spans and 8192 UTF-8 bytes
are accepted. Optional span font size is 6–256 CSS pixels; color components are
0–1. Bold selects weight 700 (otherwise 400); italic and underline are independent.
Wrapping is `none`, `word` or `character`; overlong words break by Unicode scalar.
Alignment is `start`, `center` or `end`; line height is 1–4 times font size, at
least the font's natural line height; letter spacing is 0–64 pixels; max lines is
1–256. CRLF/CR normalize to LF and tabs to four spaces. Unsupported characters
paint a replacement glyph and increment `missing_glyphs`; other control characters
are rejected. This legacy mode uses scalar-glyph layout. [Authored font shaping](text-shaping.md) opts into Rust-owned script shaping, bidi, ligatures and cluster-safe wrapping with explicit font packets and browser glyph outlines.

The bundled Roboto regular/italic variable fonts supply native measurement and
browser painting. Their bytes and SIL Open Font License are in
`crates/engine_features/assets/fonts/`; the Wasm runtime exposes `ui_font_data`
and `ui_font_license`. Reports identify a family by the hash of both font files.
No system-font substitution or network font request is used for measured text.
The DOM adapter disables optical-size substitution, kerning and ligatures.
Player and Studio candidates await both FontFaces before admission; failure
rejects the candidate. Cancellation may complete an immutable font-cache entry,
but completion cannot access a freed runtime or report to a replaced host. The
cache admits at most eight distinct runtime font families per page.

Rust retains four immutable bundled-font metric sets (regular/italic at weights
400/700), with 128 unscaled ASCII glyph entries per set. Other Unicode scalars
use direct glyph lookup on the same parsed face. Text, layout, input and world
state are never cached here; the metric tables are absent from saves. Scaling,
spacing, replacement-glyph reporting and validation retain their original order.

Intrinsic sizing and automatic height use an internal dimensions-only path for
bundled scalar text. It runs the same validation, glyph measurement and line
breaking as the full report, including expanded-text limits and empty/trailing
lines, but does not allocate paint fragments or report strings. Public text/layout
queries still return complete reports. Shaped and bitmap text retain their full
measurement path; no layout result is cached across queries or ticks.

Bundled span normalization borrows the source string when it contains no carriage
returns or tabs. Otherwise it runs only the required replacements, folding CRLF/CR
to LF and expanding tabs to four spaces. The existing control-character and expanded
byte-limit checks still run in the same order; normalization retains no state.
Plain labels also borrow their fallback text instead of copying it into a span.
Temporary glyph storage reserves the normalized span's Unicode scalar count,
and style storage reserves the selected span count. These buffers live only for
the measurement call; they do not retain text or layout across calls.

`measure_ui_text` returns font identity, plain text, intrinsic size, unwrapped
width, line count, truncation, missing-glyph count and positioned styled fragments.
Resolved UI elements include this `text` report with padding and scroll applied
to fragment positions. Native agents inspect these exact reports without opening
a browser. Browser painting remains a separate acceptance check.

## Observe before editing

Native project inspection resolves authored UI without executing startup:

```sh
engine ui-layout --project PROJECT --request ui-query.json
```

```json
{
  "scene": "scenes/main.scene.json",
  "viewport": [320, 568],
  "scroll": {},
  "input": {
    "controls": [{ "entity": "41000000-0000-4000-8000-000000000041", "value": [0.37, 0.71] }]
  }
}
```

Use IDs belonging to the queried scene. The response identifies the document,
scene revision and validation catalog; `scope` is `authored_ui_without_startup`.
`layout` contains all resolved elements, deterministic `focus_order` and bounded
`diagnostics`. Optional `input` contains mapped logical actions. The observation
requires a current selected application and refuses pending authoring recovery.
It does not build, recover journals or mutate source.

For gameplay-driven UI, use [scenario live observations](../guides/scenario-feedback.md#observe-live-ui-at-input-boundaries).
They resolve the running world's bound state at specified input boundaries, apply
ordinary assertions and compare the reports after save restoration. Native feedback
runs them before Wasm compilation; paired verification compares the same live reports.

### Batch authored observations

Use `engine ui-layout-batch --project PROJECT --request ui-batch.json` (HTTP
`POST /api/ui-layout-batch`, MCP `engine_ui_layout_batch`) for up to 16 observations:

```json
{
  "validation_catalog": "ORIGINAL_CATALOG_HASH",
  "queries": [
    {
      "query": { "scene": "scenes/main.scene.json", "viewport": [390, 844] },
      "document_revision": "ORIGINAL_DOCUMENT_HASH"
    },
    {
      "query": { "scene": "scenes/main.scene.json", "viewport": [1280, 720] },
      "document_revision": "ORIGINAL_DOCUMENT_HASH"
    }
  ]
}
```

Replace the hash placeholders with original observations. Guards are optional for
exploratory reads; verification supplies them and never refreshes a stale guard
silently. Discover the exact contract as operation `ui-layout-batch`.

The response's ordered `results` contain the complete single-query envelopes,
including revisions, layout, diagnostics and mapped input. The operation dispatches
to the current application once, holds one project observation guard, and admits
each distinct scene path once. Viewports for the same document share its semantic
revision. Each query measures its own layout and maps its own input. There is no retained cache, startup, simulation advance or authored write.
The observation guard coordinates public project operations; arbitrary external
file writes remain outside that locking contract.

Requests are limited to 1..16 queries and 64 KiB; retained results are limited to
8 MiB of compact JSON. Invalid queries, pending recovery, stale builds or supplied guards fail the
complete call without partial results. A response-capacity error names the failing
index; split the original request while preserving its guards.

The verifier batches the same scene/viewport cases, retains individual layout
reports and applies the same UI policy. It reports `query_processes` and preserves
batch requests and responses, including failures. The CLI returns compact JSON,
and each per-viewport evidence file stores the complete layout on one line.
Only response-capacity failures may
be split automatically; a single oversized result uses the original single-query
transport limit and the same revision/catalog comparisons. Stale observations
remain failures.

Repeat exact single/batch comparisons and deliberately broken UI checks with
`scripts/check-ui-layout-batch.py`; see the [scripts guide](../../scripts/README.md).
On the Workshop scene, sharing the revision reduced the median for a 16-viewport
worker call from 94.3 to 87.7 ms across eight warm pairs. The guarded three-viewport
authoring command took about 0.68 s in both versions. See the original
batch acceptance for the batching comparison.

After a Rust edit, [native authoring](../guides/native-authoring.md#check-authored-ui-before-wasm)
exposes this same batch solver without compiling Wasm or selecting a publication.
That wrapper requires the complete original native context, catalog and every
document revision, and rechecks the scene read set before returning. Ordinary
`ui-layout-batch` retains its current paired-build and optional-guard behavior.

Wasm `ui_layout(JSON.stringify({viewport, scroll}))` returns the layout report
for the current simulation. `map_ui_input(JSON.stringify({controls}))` maps virtual
controls. Live resource bindings and visibility can differ from authored values;
compare native authored and live reports only when that distinction is accounted
for. `GameHost.uiState()` adds focused UUID and device ownership counters.

Each resolved element includes:

| Field                               | Meaning                                                            |
| ----------------------------------- | ------------------------------------------------------------------ |
| `rect`                              | Resolved x/y/width/height in CSS pixels                            |
| `clip`                              | Painted and hittable intersection with ancestor clips and viewport |
| `content_size`                      | Inner content extent, excluding padding                            |
| `scroll`, `scroll_max`              | Clamped current offsets and maximum offsets                        |
| `scrollable`                        | Authored scroll container, even if its content currently fits      |
| `visible`, `interactive`, `z_index` | Presentation and input eligibility                                 |
| `text` (optional)                    | Font metrics, line/truncation observations and positioned rich fragments |

Diagnostics include overflow, clipping, interactive overlap and hit targets below
44 × 32 CSS pixels. They are observations, not automatic repairs or a complete
accessibility certification. A partially clipped control may be visible yet too
small to use; inspect its `clip`, not only its full rectangle.

## Automatic acceptance checks

`engine verify --project ROOT --output ROOT/.engine/evidence/NEW` checks every
authored scene and the initial live player at desktop, portrait and short landscape
sizes. It fails on unexpected Rust layout diagnostics and measured-text truncation
or missing glyphs. Configure viewports and narrowly explained entity/code
allowances in `verification.json`; see [verification](../guides/game-verification.md#project-configuration-and-ui-checks).
The existing `ui-layout` observation remains read-only and returns diagnostics
without treating ordinary layout findings as transport errors.

## Touch, keyboard and gamepad

A virtual control belongs on a UI entity. It cannot also declare a click action.
Actions must be registered by the application.

```json
{
  "kind": "stick",
  "x_action": "move_x",
  "y_action": "move_z",
  "x_scale": 1,
  "y_scale": -1,
  "deadzone": 0.15
}
```

Stick samples are `[right, up]` relative to the resolved rectangle's fixed center.
Rust applies a radial deadzone, optional axis scales in −1..1 and bounded merging.
Signal Run uses `y_scale:-1` because its forward action is negative Z.

A hold control is `{ "kind":"hold", "action":"jump", "value":1 }`; its sample
is `[pressure,0]`. Multiple fingers can hold distinct controls simultaneously.
The host caps admitted ownership and aggregates no more than ten distinct control
samples. Quick press/release retains one sample; cancel, lost ownership, blur,
scene replacement and disabled input release controls. Rejected excess admissions
are reported rather than silently growing device state.

Tab or a button pointer press enters UI focus. Arrow keys navigate and Enter/Space
activate. Escape or clicking the canvas exits. PageUp/PageDown/Home/End scroll the
nearest focused scroll container. Sticks are interactive but not focusable.
Gamepad View/Select (button 8) toggles UI focus only when no authored input map
claims it. D-pad/A route to UI only while focused, preserving unfocused gameplay.
An authored click action remains a one-sample pulse; hold controls remain held.

See [focus scopes and modal routing](ui-focus.md) for nested dialogs, shared
keyboard navigation, background input blocking and lifetime-safe focus restoration.

## Examples and verification

`examples/ui.scene.json` is an asset-free laboratory with a scrollable command
list, a movement stick and a hold button. Workshop, Tactics and Signal Run use the
same engine components. The pure `scripts/example_ui_layout.py` helper is shared
with their source generators. `scripts/author-responsive-ui.py GAME` writes only
a draft under `.engine/scratch`; adding `--publish` submits an observed guarded
transaction. Signal Run's three documents publish as one validated world edit.

```sh
node crates/engine_features/examples/verify_ui_text.mjs
npm run test:host
node scripts/check-ui-conformance.mjs
node scripts/check-ui-browser.mjs --output test-results/ui-browser --backend all
```

The measured-text helper builds a standalone engine-only native/Wasm example and
compares all 12 layout reports and 12 measurement reports exactly, including font
identity, fractional coordinates and complete unchanged checkpoints. It writes to
`target/ui-text-conformance`; it makes no browser-font painting claim. Host tests
cover literal styled fragments, unchanged DOM reuse, font loading/failure and
candidate cancellation as well as legacy layout and device behavior.

The general UI conformance helper compares complete native/Wasm layout and input reports across four
viewports, three scroll positions and diagonal/deadzone/hold samples, while
requiring unchanged complete simulation and authored source. The browser helper uses the
real renderer and shared host on WebGPU and WebGL2, retaining screenshots and
full observations at desktop, portrait and short landscape sizes. It exercises
keyboard focus/scroll, mocked standard gamepad input and two simultaneous CDP
touch contacts. Synthesized contacts do not establish physical mobile-device
compatibility or performance. Selected unavailable backends fail the check.

For a migrated game's retained matching web package:

```sh
node scripts/check-ui-browser.mjs --project PROJECT --web MATCHING_WEB \
  --scene scenes/main.scene.json --smoke-only --output NEW_DIRECTORY
```

Smoke mode checks resolved rectangles and captures the HUD, without claiming
control behavior or gameplay completion. Acceptance identities, commands and
limits are recorded separately in `evidence/ui-acceptance.json` after actual runs.

## HUD bindings and edge anchors

Scalar bindings accept `{value}` and explicit decimal precision `{value:.0}`
through `{value:.6}`. For example, `"Speed {value:.1} m/s"` requires a numeric
resource field. Plain `{value}` preserves integers and genuine f64 precision;
f32 fields use their shortest round-trip spelling instead of widened JSON digits.
Expansion is limited to 8,192 bytes. Each resource is projected once per UI update,
shared by all its bound labels; only one resource projection is retained at a time.

Big numbers use their own tokens. `{value:big}` (suffix notation, three significant
digits), `{value:big.N}`, `{value:sci.N}`, `{value:eng.N}` and `{value:letters.N}`
format a [BigNum](big-numbers.md) with `N` significant digits, a single digit from 1
to 6. Only `big` has a default; `{value:sci}`, `{value:big.0}`, `{value:big.7}` and
misspellings are rejected like any bad token. The bound value is a canonical BigNum
string, a JSON integer that fits a `u64`, or another non-negative finite number;
negative numbers, non-canonical text (`"1.50e1"`), `null`, booleans, arrays and
objects fail like `{value:.N}` on a non-number. Display floors, so players never see
an amount they cannot afford, and uses integer arithmetic only, so native and Wasm
text match. Big tokens may be mixed with `{value}` and `{value:.N}` in one format.

| Value | Token | Text |
| --- | --- | --- |
| `"1500"` or `1500` | `{value:big}` | `1.5K` |
| `999.99` | `{value:big}` | `999` |
| `0.5` | `{value:big}` | `0.5` |
| `"123456"` | `{value:big.1}` | `123K` |
| `"1e36"` | `{value:big}` | `1aa` |
| `"1.23456e2061"` | `{value:big.2}` | `1.2zz` |
| `"1.23456e45"` | `{value:sci.3}` | `1.23e45` |
| `"1.23456e46"` | `{value:eng.3}` | `12.3e45` |
| `"1500"` | `{value:letters.3}` | `1.5aa` |

Legacy anchors include `top_center`, `bottom_center`, `center_left` and
`center_right`. On a centered axis the position is an offset from the center;
on an edge axis it is an inset. `fit_viewport` reserves symmetric margins only on
edge axes, then clamps the final rectangle. Container layouts remain the preferred
way to align a group or give text padding; a parent panel's padding and a child's
alignment are separate authored properties.

## Progress fills

Add `engine.ui_progress@1` to an ordinary UI element for a noninteractive fill.

### Intra-element draw order

Both native desktop and browser adapters paint a single element's layers in this
fixed order (bottom to top):

1. `engine.ui@1` `background` (or resolved `engine.ui_style@1` `background`)
2. `engine.ui_image@1` (stretched icon or nine-slice panel, followed by its optional `overlays` in order)
3. `engine.ui_progress@1` fill (`color`)
4. Style border (and optional stylized `face_image` when `engine.ui_style@1` uses face layers)
5. Text (`engine.ui@1` / `engine.ui_text@1`)

Because `background` paints underneath `engine.ui_image@1`, an outline nine-slice
frame with a transparent or translucent center can set the element's `background`
as its opaque or tinted plate without adding a second entity. Because
`engine.ui_progress@1` paints above `engine.ui_image@1` and beneath text, a framed
HP or XP bar with both a nine-slice image and a progress component on the same
element displays its fill cleanly on top of the frame plate.

In the native Android and iOS apps (not yet in the [browser shell](../guides/web-shipping.md)),
the UI stays inside the safe area, with one exception for what is drawn there: an element whose solid `background` covers the whole UI viewport (a modal's
backdrop, for example) also tints the status bar and home indicator areas. It does
not do so while hidden, fully transparent, clipped by a parent, or drawing an image,
embedded view, progress fill or border. To keep such an element inside the safe area,
make it one unit smaller than the viewport.

> **Upgrade note (intra-element paint order):** `engine.ui_progress@1` fills
> paint **above** `engine.ui_image@1` and **below** style borders and
> `engine.ui_style@1` `face_image`. Projects that previously placed a bar's
> outer border frame in `engine.ui_image@1` on the same element as
> `engine.ui_progress@1` will see the progress fill cover that frame unless they
> either:
>
> - set `fill_inset: [top, right, bottom, left]` on `engine.ui_progress@1` to
>   keep the fill inside the frame's border pixels, or
> - move the frame nine-slice to `engine.ui_style@1`'s `face_image`, which
>   paints over the progress fill and beneath text.

`value`, `min` and `max` are finite numbers bounded to ±1e12, with `max > min`.
The shared solver clamps the displayed fraction to 0..1; it does not change the
underlying value. `direction` is `right` (default), `left`, `up` or `down`.

An optional `fill_inset: [top, right, bottom, left]` (default `[0, 0, 0, 0]`,
finite values in `0..=32768` logical pixels; omitted from serialization when all
zero) shrinks the progress fill region inward before applying `fraction` and
`direction`. If an element's width or height is smaller than the matching inset
sum, the resolved fill extent clamps cleanly to `0`.

An optional `binding: {"resource":"game.stats@1","pointer":"/health"}`
reads a numeric resource scalar during live layout observation. The resource
remains the sole current value authority. Authoring inspection uses `value` as a
preview fallback. Missing or nonnumeric live bindings fail explicitly. No fill
fraction, viewport or device state is added to checkpoints.

## World-space roots

`engine.ui_world_anchor@1` places a UI root at either an explicit target entity's
composed world origin (`target: "<uuid>"`) or a direct world-space coordinate
(`position: [x, y, z]`, e.g. for floating damage numbers or world-space labels
without a target entity), plus a world-axis `offset` in meters. Exactly one of
`target` or `position` must be supplied. `pivot` defaults to `[0.5,1]`
(bottom center); the root's `UiElement.rect` x/y become pixel offsets from that
point. Its width, height, padding and descendants retain the ordinary UI layout.
World roots keep their attachment when they leave the viewport; `fit_viewport`
does not pin them to an unrelated screen edge.

When using `target`, it is an ordinary declared live UUID reference. Remove or rebind the
anchor in the same guarded edit or runtime batch when removing its target.
Validation rejects dangling references. A defensive query of an intermediate
absent target hides its subtree. Replacing a target under the same UUID uses the
new incarnation's current pose and snaps presentation rather than blending from
the destroyed instance.

Browser and native hosts project the sampled target through the camera used for
that render, then pass bounded normalized positions to the shared Rust solver.
Behind-camera and depth-clipped points hide the complete subtree. World target
points are bounded to ±100000 meters. Authored inspection without a camera hides
world roots while retaining their layout/text reports. Projection maps, viewport
size, clipping and interpolation histories are observations, never save authority.
