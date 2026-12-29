# UI focus scopes and modal routing

`engine.ui_focus_scope@1` adds a bounded focus boundary to an entity with
`engine.ui@1`. It uses the UI parent hierarchy, independently of transform parents.
Discover its registered contract with `engine discover`; author or capture it with
ordinary guarded scene/prefab operations.

```json
{
  "active": true,
  "modal": true,
  "order": 0,
  "default_focus": "43000000-0000-4000-8000-000000000011",
  "back_action": "close_settings"
}
```

`default_focus` is optional and must reference a UI descendant (or the scope
itself). It participates in reference validation and prefab remapping. Repair
inbound references explicitly when destroying that entity. An unavailable,
disabled or clipped default falls back to the first eligible control.

`back_action` is optional and must name a registered logical action. Only a modal
scope may set it; it is a validation error on `"modal": false`. A scope without it
serializes exactly as before.

An active scope participates only while its UI ancestry is visible. Deactivating
it removes its routing constraint; it does not hide the panel. Game code owns
opening, closing, confirmation and pause policy. A modal does not pause clocks.

## Shared routing

Rust resolves active scopes in increasing hierarchy depth, then authored `order`,
then UUID order. The last modal wins. The keyboard scope is the last active scope
inside that modal, or the last active scope overall when no modal exists. Only
its active ancestor chain is retained for focus restoration. Unrelated nonmodal
scopes cannot steal keyboard focus from a modal. Authors should align visual
layering with this explicit scope order; routing does not change paint geometry.

The top scope constrains keyboard/controller focus traversal. The modal boundary
also blocks pointer activation, virtual controls, scrolling and widget edits
outside its subtree. Its background controls remain painted. Empty modals still
capture input. Browser and native hosts suppress physical gameplay samples while
a modal owns input and clear held ownership at transitions. **Back.** Escape is
consumed by the active modal. A fresh (non-repeat) Escape press also pulses the
active modal's `back_action`, if it has one, as a logical action with value 1 for
one fixed tick, exactly as a UI button pulses its `action`. Android Back, browser
back and controller cancel all arrive as this Escape. Precedence is unchanged above
it: a captured drag takes Escape and only cancels the drag (no pulse), and a paused
native host's Escape resume comes first. A focused widget's uncommitted edit is
still cancelled by the same press. The press keeps focus and does not close,
deactivate or hide anything: the game's system for that action decides, and it may
ignore the pulse. Native hosts drop the pulse at the fixed-tick commit unless the
same modal entity (same generation) is still the active modal and still names that
action, so a press cannot act on a dialog that opened after it. A modal without
`back_action` consumes Escape and does nothing, as before. Outside a modal, Escape
keeps its existing behaviour (release focus, then the host's own use). Generic
logical actions stay trusted game input.

`UiLayoutReport.routing` exposes the active chain, modal, default, eligible
members, original focusable members and live entity generations. The existing
`focus_order` is already filtered. `eligible_controls` includes eligible visible
panels for scroll routing; `interactive` and `focus_order` remain the actual
activation/focus checks. Authored queries use initial generation zero; live queries
retain runtime generations after spawning.

Schedule scope-changing gameplay systems before `features.ui_widgets` when they
must affect widget edits in that tick. Scope admission reads current
`UiElement.visible` intent, avoiding the previous `features.ui` presentation sample.
Typed widget edits recheck the current modal boundary at their fixed-tick commit,
so an edit queued before a dialog opens cannot change a covered control. Virtual
hold/stick mapping applies the same boundary. Generic logical actions are still
trusted game input: a modal is not an authorization boundary against a plugin or
scenario deliberately submitting actions.

## When focus is painted

A press or touch focuses the control it hits, but adapters paint focus only for
people who use it. **Focus visibility** is a transient device observation: it starts
false and is false again after a UI reset, load or session replacement. A key or
controller input that moves or uses focus (Tab, arrows, Enter, Space, Page/Home/End,
and whatever a host maps to these) makes it true in the same frame. A pointer or
touch press makes it false. In a browser, DOM focus that arrives without a press or
a host command (a screen reader, Tab from another part of the page) makes it true if
the browser itself would show it (`:focus-visible`).
Reconciliation, a modal's default
focus and restoration leave it unchanged. A focused text input always paints as
focused.

Focus paint is the default outline, the `focused` variant of a styled control, the
focused cell or option highlight of lists and collections, and focused collection
buttons. Visibility changes nothing else: focus, routing, scopes, restoration,
reports (`data-focused` in the browser) and saves are the same either way. The
browser marks painted focus with `data-focus-visible` and never paints from its own
`:focus-visible` state.

## Focus lifetime and saves

`ui_focus_transition(report, state, command)` owns reconciliation, explicit focus,
next/previous and directional navigation. Browser `WasmSimulation.ui_focus` calls
the same helper using a compact focus-only observation; native UI calls it directly.
Text, glyph paths and image data are not copied back into the Wasm focus request.
Directional selection uses control centers and stable focus order. Host state is
bounded and transient.

When the browser reuses a layout and Rust reconciliation leaves the focus state
unchanged, the host can reapply the resolved DOM focus on later frames. A new
layout, focus command or replaced runtime requires a fresh policy decision. The
browser indexes each routing report’s eligible controls for pointer and keyboard
lookups and replaces that index when it accepts a new report.

Opening a scope records the previous focus. Closing it restores that control only
if its generation and current eligibility remain valid. Hidden, disabled, destroyed
or recreated controls cannot recover a stale focus receipt. Recreating a scope
also invalidates its old history. Native and browser adapters release affected
pointer/key ownership; the browser replaces DOM nodes on generation changes so
queued events from a detached node cannot edit its replacement.

Authored/live scope components survive ordinary checkpoints. Device focus, its
history, DOM composition and pointer capture do not. Hosts reset those observations
on load or session replacement and resolve an active scope's default again.
Queries and focus navigation do not mutate simulation or saves.

## Verification

The small `examples/ui-focus.scene.json` fixture contains settings and nested
confirmation scopes plus covered and eligible widgets. Its controls bind the
bundled arena’s `dash` action. Build the native fixture with the same arena
registration as the SDK browser Wasm, then run the conformance and browser checks:

```sh
./scripts/build-web.sh
cargo build -p engine_runtime --features bundled-arena --example ui_focus --locked -j2
node scripts/check-ui-focus.mjs test-results/NEW_FOCUS
node scripts/check-ui-focus-browser.mjs --proof test-results/NEW_FOCUS --output test-results/NEW_BROWSER
```

The first command compares complete native/Wasm layout, focus decisions and saved
widget continuation. The browser check uses native-generated checkpoints to drive
scope changes and real keyboard/pointer input to verify device routing, opener
restoration and saves on WebGPU/WebGL. It creates no game or compiler cache.
`check-native-player.py` additionally runs the nested scope tape in a real native
window and compares complete native/Wasm recorded state. Mobile touch/lifecycle
checks establish regression behavior separately; they are not physical-phone
performance or complete accessibility acceptance.

The acceptance record pins the verified sources,
device evidence and remaining limits.
