# Responsive authored UI

UI rectangles, clipping, scroll bounds, focus order and virtual control mapping
are resolved in Rust. The browser applies that report to DOM nodes and collects
device input. Native tools and Wasm therefore share the same layout and action
semantics; JavaScript does not reimplement the solver.

Live queries borrow typed components for one immutable observation through
`resolve_world_ui_layout` and `map_world_ui_input`. Authored Scene queries use
the same algorithms and validators. The browser still requests a fresh report
on every render, including when ticks repeat; it only skips DOM writes whose
values are unchanged. Resize, scrolling, restore and runtime replacement do not
depend on a tick-based cache.

`engine.ui@1` still supplies text, resource binding, color, font, anchor and the
legacy rectangle. Existing scenes without a layout component retain that layout.
`engine.ui_state@1` supplies current bound text and visibility. Layout and device
observations do not change checkpoints, gameplay state or save identity.

## Layout contract

Add `engine.ui_layout@1` to a UI entity. Its `parent` is another UI UUID, independent
of the transform hierarchy. A parent must itself have `engine.ui@1`. Cycles,
missing parents, depth above 32 and more than 256 UI elements are rejected.

Prefab capture follows transform descendants, not UI ancestry. Select every UI
node explicitly when capturing a UI group; incomplete UI references are rejected.
Instantiation and rebase remap the explicit parent UUIDs.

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

- `direction` is `overlay`, `row` or `column`. Children sort by `order`, then UUID.
- Width and height use `px`, `percent` (0–100), or `fill` (positive weight). Missing
  lengths use the legacy rectangle size, except cross-axis stretch in flow.
- Padding is top/right/bottom/left. `align` is start/center/end/stretch;
  `justify` is start/center/end/space_between.
- Root anchors retain their legacy meaning. Overlay children anchor inside the
  parent's padded area. Flow children use rectangle x/y as offsets: use zero for
  ordinary row or column children.
- `overflow` is visible/clip/scroll. Hidden entities retain layout space and hide
  descendants. Scroll offsets clamp to the available content extent.

There are no automatic breakpoints, text measurement, wrapping rows or rich text
in this contract. Authors choose bounded dimensions, nesting and scrolling.
Changing a box does not automatically reduce its font size. Inspect and capture
narrow and short viewports before claiming that a HUD fits.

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

Diagnostics include overflow, clipping, interactive overlap and hit targets below
44 × 32 CSS pixels. They are observations, not automatic repairs or a complete
accessibility certification. A partially clipped control may be visible yet too
small to use; inspect its `clip`, not only its full rectangle.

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

## Examples and verification

`examples/ui.scene.json` is an asset-free laboratory with a scrollable command
list, a movement stick and a hold button. Workshop, Tactics and Signal Run use the
same engine components. The pure `scripts/example_ui_layout.py` helper is shared
with their source generators. `scripts/author-responsive-ui.py GAME` writes only
a draft under `.engine/scratch`; adding `--publish` submits an observed guarded
transaction. Signal Run's three documents publish as one validated world edit.

```sh
node scripts/check-ui-conformance.mjs
node scripts/check-ui-browser.mjs --output test-results/ui-browser --backend all
```

The first compares complete native/Wasm layout and input reports across four
viewports, three scroll positions and diagonal/deadzone/hold samples, while
requiring unchanged complete simulation and authored source. The second uses the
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
limits are recorded separately in `ui-acceptance.json` after actual runs.
