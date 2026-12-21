# Anchored popups and tooltips

`engine.ui_popup@1` opts a UI subtree into shared Rust anchoring. It contains no
inventory, inspection, menu-opening or other game policy. Author it through the
ordinary guarded scene/prefab operations and discover its registered descriptor.

```json
{
  "engine.ui_layout@1": {
    "parent": "43000000-0000-4000-8000-000000000011"
  },
  "engine.ui_popup@1": {
    "anchor": "43000000-0000-4000-8000-000000000011",
    "mode": "tooltip",
    "placement": "bottom",
    "align": "center",
    "gap": 8,
    "viewport_margin": 4,
    "delay_ms": 500
  }
}
```

The popup requires `engine.ui@1` and `engine.ui_layout@1`. Its UI parent must equal
its distinct, existing UI anchor UUID. Both references participate in ordinary
reference validation and prefab remapping. Repair both when changing the anchor.
An anchor cannot belong to any popup subtree, so nested popups, self-anchors and
anchor cycles are rejected. Popups share the scene’s limits of 1,024 UI elements
and 32 logical ancestry levels. Gap and margin are finite CSS pixels in `[0,1024]`.
Delay is an integer in `[0,60000]` milliseconds.

Authoring deletion must leave a reference-valid candidate: remove the popup subtree
with its anchor, or rebind both `anchor` and `ui_layout.parent` in the same guarded
edit. Transient cleanup does not repair dangling authored references.

## Geometry and ancestry

A popup retains its logical UI ancestry for visibility and modal routing. It is
detached from its parent's layout flow and intrinsic measurement, and breaks out
of ancestor clips and scroll offsets. Its position follows the anchor's completed,
scrolled rectangle. A fully clipped, hidden or explicitly disabled anchor hides the
popup subtree; a partly clipped anchor can still show its popup. Popup descendants
use ordinary local flow, padding, clipping and scroll rules.

Popup width/height use the viewport as their available size, including percentage
and fill lengths; auto size still measures its own ordinary descendants. The UI
rectangle's x/y are explicit pixel offsets added to the placed position. Its
legacy `anchor` and `fit_viewport` fields do not position or resize popup roots.
The four sides are `top`, `bottom`, `left` and `right`. Alignment is `start`,
`center` or `end` across that side. Rust tries the preferred side, flips to its
opposite only if the preferred side does not fit and the opposite fits, then clamps
both axes to the viewport margin. A margin exceeding half the viewport is bounded
to half on that axis. Oversized content keeps its leading margin and its authored
size and is viewport-clipped; it is never scaled to fit.

Authors set ordinary `z_index` on the popup and its descendants. There is no
implicit layer promotion. Shared hover hit selection uses decreasing `(z_index,
UUID)` order and clipped rectangles. Tooltip subtrees never intercept pointer,
scroll, drag or focus input, including while drawn over their anchor.

## Tooltip and manual modes

`tooltip` is the default mode. Its entire subtree must be noninteractive: no
button actions, virtual controls, typed widgets, drag/drop declarations, focus
scopes or scroll containers. It opens after continuous eligible pointer hover or
device focus for `delay_ms`. The anchor's visible, modal-eligible ordinary UI
descendants also qualify, so a decorative label or focused child does not restart
the delay. Popup subtrees are excluded from that trigger set. Leaving both hover
and focus hides the tooltip immediately. A zero delay opens at the first eligible
device observation. Ordinary layout queries with no device state keep tooltips
hidden.

Shared Rust hit surfaces include visible, modal-eligible interactive controls and
anchor trigger descendants. Unrelated passive decorations pass pointer hover
through; interactive overlays cover underlying anchors. Browser and native hosts
submit a raw CSS-pixel pointer to the same selection helper, so a passive panel
anchor can show a tooltip without intercepting gameplay clicks. Hover never moves
focus or synthesizes a logical action. Existing focusable controls retain the
ordinary keyboard/controller focus rules; adding a popup does not make an anchor
focusable.
Touch input clears an earlier mouse hover; a tap can still establish eligible
focus and start its delay. Pointer departure clears hover without cancelling an
independent captured drag.

`manual` uses ordinary UI visibility intent, without hover/focus delay. Game code
owns opening, closing and all effects. Its descendants may be interactive and use
the containing anchor's scope/modal rules. Focus scopes anywhere within either
kind of popup subtree are rejected: author the scope above the anchor instead.
This prevents a popup hidden by sampled anchor clipping from introducing an
invisible modal boundary into viewport-independent fixed-tick input admission.
Manual popup descendants outside the active modal are hidden and ineligible;
background controls follow the existing modal contract.

## Device lifetime and saves

`UiLayoutReport.popups` describes availability, authored declaration, root/anchor
entity generations, subtree members, originally visible members and eligible
trigger members. `popup_hover_surfaces` contains the compact shared hit projection.
`UiPopupObservation::from_layout` copies those bounded fields without text, glyphs
or images. `ui_popup_transition` applies visibility to a complete layout report;
`ui_popup_observation_transition` returns the same member visibility map for the
browser adapter. Placement is already resolved in the shared layout.

`UiPopupSample` carries an explicit integer monotonic `elapsed_ms`, optional raw
`pointer`, and `hovered`/`focused` UUID receipts. A pointer sample takes precedence
over the hover receipt. Milliseconds are bounded to `9007199254740991` for exact
JSON transport. Repeated equal timestamps are allowed. A backwards/out-of-range
clock clears pending activation and hides tooltips; the next valid observation
begins a fresh delay. Missing or newly recreated roots/anchors, changed popup
declarations, lost visibility and modal exclusion also discard their delay.

Hosts own `UiPopupState` as transient presentation data and clear it on blur,
load, world/session replacement and input cancellation. A host must not reuse old
pointer or focus receipts after that boundary. Authored/live popup declarations
survive checkpoints, while hover, focus, pending delay and shown tooltips do not.
Neither observation helper ticks simulation, invokes game callbacks, changes UI
widget authority or writes game state. Tooltips can continue presentation timing
while simulation is paused.

## Verification

Focused shared tests cover detached measurement, clipping breakout, viewport
sizing/oversize clipping, flip/clamp placement, manual controls, tooltip rejection,
hover/focus/descendant activation, passive anchors and interactive occlusion,
modal exclusion, delayed cleanup, generation/source changes, monotonic-clock bounds
and checkpoint immutability:

```sh
cargo test -p engine_features --test it --locked -j 2 -- ui_popup:: ui_layout:: ui_focus:: ui_drag::
cargo clippy -p engine_features --all-targets --locked -j 2 -- -D warnings
```

The existing inventory/drag fixture supplies the browser/native popup proof; it
creates no new game or compiler cache. `scripts/check-ui-popup-browser.mjs` owns
assertions and evidence, while `scripts/fixtures/ui-popup-browser.html` and
`ui-popup-browser.mjs` own the browser fixture. The fixture paints without stepping
simulation; the driver checks that the complete checkpoint stays unchanged.
Real browser/native device acceptance is separate from these CPU tests, and any
unavailable host must remain an explicit evidence limit.

The [feature acceptance record](../evidence/ui-popup-acceptance.json) pins the original feature
sources and evidence. The [readability follow-up](../evidence/ui-readability-acceptance.json)
records the subsequent refactor and behavior-equivalence checks. Neither CPU
equality nor browser/mobile execution closes the pending macOS window acceptance.
