# Virtualized UI collections

Use `engine.ui_widget@1` with `control.kind: "collection"` for a large fixed-height
list or grid. One entity owns the collection. Rust projects only the rows that
intersect its viewport; the browser reuses a cell pool and the native painter
paints the same bounded cells. Each collection counts as one of the scene’s
1,024 UI elements.

```json
{
  "control": {
    "kind": "collection",
    "collection": {
      "items": [
        {"id": "sword", "label": "Iron sword", "disabled": false},
        {"id": "potion", "label": "Health potion", "disabled": false}
      ],
      "columns": 1,
      "row_height": 32,
      "max_selected": 1
    }
  }
}
```

Attach the widget to an ordinary UI entity with an explicit viewport size, such
as `rect: [20, 80, 320, 224]`. `columns: 1` is a list; 2–8 equal-width columns
form a grid. The collection owns scrolling inside this viewport; do not add a
second scrolling UI layout for its cells. Collections have no child ECS entities.
The normal root UI style, focus/modal routing, visibility and widget editing
rules apply. Labels are plain text; optional cell presentation adds images, secondary text and badges. Game code owns the item data and any sorting,
filtering, purchases, inventory rules or activation effects.

## Bounds and identity

A declaration holds 0–4,096 unique items with at most 1 MiB of ID/label bytes.
IDs have 1–96 UTF-8 bytes; labels have at most 1,024 bytes. Neither permits control
characters. Rows are 16–1,024 CSS pixels high, with 0–64 selected IDs. At most
128 cells may intersect a viewport, with capacity reserved for a partial row. An oversized viewport
fails explicitly: use fewer columns, taller rows or a smaller viewport.

The saved `UiValue::Collection` contains the declaration's structural hash, owner
incarnation, selected IDs, focused item ID, top-row anchor ID and its fractional
pixel offset. A cell slot is only a rendering allocation. Never use it as an item
ID or store it in gameplay state. Pointer presses capture the item ID; scrolling
or recycling a cell between press and release cannot select its new occupant.

`UiCollection::view` and `command` are shared native/Wasm functions.
`UiResolvedElement.collection` carries the visible cell report. `view` is read-only
and clamps presentation to the current viewport without changing saved state.
The browser's `WasmSimulation.ui_collection` bridge observes the live declaration,
accepts a bounded device draft and returns its value plus visible cells.

These bounds limit rendered nodes and painting, not source residency. Items remain
inline in the widget, and validation/source hashing scans that bounded declaration.
This is not a remote paging or asynchronous data-source API.

## Reusable cell presentation

Add optional `presentation` inside the collection declaration. Its `items` map
uses the same stable item IDs as `items`; omitted entries use the primary label.
For example, beside the `sword` and `potion` items above:

```json
{
  "presentation": {
    "items": {
      "sword": {
        "secondary": "Rare",
        "badge": "×2",
        "image": {
          "texture": "CONTENT_SHA256",
          "size": [128, 128],
          "source": [0, 0, 32, 32]
        }
      }
    },
    "style": {
      "font_size": 12,
      "padding": [2, 4, 2, 4],
      "gap": 4,
      "pressed": {"background": [0.3, 0.25, 0.05, 1]},
      "focused": {"border_width": 2, "border_color": [1, 0.8, 0.2, 1]}
    }
  }
}
```

Replace `CONTENT_SHA256` with an imported immutable texture hash. Image fields
reuse [`UiImage`](ui-visuals.md#images-and-nine-slice-panels), including atlas
regions, nine-slice borders and tint. Every image remains a typed export and
admission dependency while its item is offscreen or its owner is hidden. Regular
UI images and collection images share the complete 128-texture/32-MiB decoded
budget; conflicting dimensions for one hash reject admission.

`prepareUiImages` scans the post-startup `state_json()` snapshot (along with the
layout report) during boot, restart and save/load. If a dynamic runtime
`UiCollection` modal starts empty, clears its authored items during startup or
populates/swaps items on demand at a fixed tick, also declare its reusable image
pool as `face_image` entries on a dormant `engine.ui_theme@1` entity (or keep
the initial items intact through startup) so boot, restart and save/load always
admit every texture.

The template applies to all cells. Rust reserves a leading square image area,
trailing badge area and remaining label area. Secondary text splits the label
area into two lines. Geometry is clipped to the fixed cell rectangle; none of
these parts changes hit testing or creates an ECS entity. Secondary text is
limited to 256 UTF-8 bytes and badges to 32, without control characters. Metadata
counts toward the collection's 1-MiB content budget. Visible rich cell text has
a combined 32,768-glyph bound across the UI.

The owner's named theme supplies base font/paint. The template `style` reuses
`UiStyleRule`; its normal paint is overlaid by selected (`pressed`), focused,
then disabled cell paint. Disabled cells are also dimmed. Hover does not change
cell paint. Primary, secondary and badge text use the shared measured-text/font
pipeline, including authored font shaping; owner rich spans are ignored because
item strings are literal. Text is clipped without wrapping. Recycled slots
replace all content and paint, including clearing missing images and labels.
Collections without `presentation` retain their existing text-cell behavior.

Use `replace_ui_collection(widget, state, replacement, tick)` to prepare a complete
runtime declaration/presentation update. Publish the returned widget and state
together using the same candidate or scheduled-system rules below. For a live
price or label change, use `update_ui_collection_presentation(widget, &labels,
presentation)` instead: it returns only a widget and leaves the value revision
unchanged. `labels` is a map of existing item IDs to replacement labels; omitted
labels remain unchanged. The helper refuses changes to structural identity.

The structural hash includes item IDs/order/disabled flags, columns, row height,
selection capacity, and button template IDs/geometry (including spacing). Labels,
images, badges and paint are excluded. Presentation-only updates preserve drafts,
scroll inertia and captures; changing structure cancels them. The items-only helper
retains surviving presentation entries and prunes removed IDs. Saves validate
and retain the declared presentation; they never recover it from recycled slots.

For custom hosts, `UiCollection::view` returns bounded cell geometry and the full
image declaration map. `present_world_ui_collection` adds shared measured text,
paint and resolved image slices. Full layout reports and the Wasm `ui_collection`
bridge already perform this presentation step. Host candidate admission must
include `view.images`, not just images on visible cells.

## Collection buttons and live prices

Declare up to three templates in `presentation.buttons`; entries in
`presentation.items.ITEM.buttons` opt individual rows into them:

```json
{
  "presentation": {
    "buttons": [{"id": "buy", "width": 70, "inset": [3, 4, 3, 0],
      "style": {"normal": {"background": [0.15, 0.3, 0.4, 1]},
                "pressed": {"background": [0.05, 0.15, 0.2, 1]}}}],
    "items": {"sword": {"buttons": {"buy": {"label": "12 K", "disabled": false}}}}
  }
}
```

Template IDs are unique 1–32 byte lowercase ASCII tags (`a-z`, `0-9`, `_`, `.`,
`-`). Width is 8–512; inset is top/right/bottom/left, each 0–256, leaving positive
width and height. Templates occupy the trailing edge, first declared outermost;
`style.gap` (default 4) reserves spacing. Missing item entries reserve their
geometry but render no button. A viewport too narrow for the template strip is
rejected. Per-item entries support `label` (64 bytes), `badge` (32 bytes), `image`,
`disabled`, and an optional paint/text `style` override. Images and text count
against the existing complete collection budgets, including offscreen entries.
The shared report includes cell-local button rectangles and measured content.

Set `max_selected: 0` for button-only rows: tapping a row focuses it without
selecting it. Mouse releases activate the same captured button; leaving cancels.
Touch movement of at least 8 units becomes scrolling, and holding a button never
starts an item drag. Disabled buttons absorb presses without selecting the row.
Left/Right move transient button focus within the focused row; Enter/Space
activate that button. Vertical navigation returns to row focus. Hosts show
pressed/focused paint with the existing `UiStyleRule`; bitmap fonts, face images,
release overshoot and the other proposed stylized UI extensions are separate work.

`engine.ui.collection_activate@1` carries `{owner_generation, source, item,
button}` with the owner in `InputMessage.entity`. Use
`ui_collection_activation_message` for typed inputs. `features.ui_widgets`
rechecks the lifetime, structural source, current item/button existence and
current disabled/visibility/modal state. It deliberately ignores value revision:
scrolling or updating a price does not invalidate an activation. Game code must
still check the current price, balance and its own gameplay rules.

Read `UiCollectionEvents` (`engine.ui_collection_events@1`) after
`features.ui_widgets`. Its ordered `{tick, events}` frame contains at most 32
`{owner, owner_generation, source, item, button}` records and clears next tick.
Rejected activations emit `ui.collection_rejected` without modifying selection or
value revision. Exact saves retain admitted events; restoration never reissues
effects or resamples eligibility. This structural hash/catalog change requires
fresh exact saves from this build.

## Input and saves

Wheel input changes the saved scroll anchor at the next fixed tick. Arrow keys
move focus by cell or row; Home/End and PageUp/PageDown reveal the destination.
Disabled items are skipped. Space/Enter and pointer release toggle selection;
with `max_selected: 1`, selecting a different item replaces the prior selection.
Scroll-to-ID is exposed as `UiCollectionCommand::ScrollTo`. Keyboard focus on the
owner remains transient device state; the focused item inside the collection is
part of its saved value. Tab moves between UI owners normally.

Commands produce a proposed `UiCollectionValue`, not a live write. Submit it through
`ui_edit_message` with the observed widget revision and `UiValue::Collection`.
The runtime rechecks revision, source hash, owner incarnation, visibility, modal
scope and disabled-item admission. Device drafts coalesce before a tick. Saving
captures committed state; pending gestures and draft cells are not checkpointed.
Load/scene replacement discards device drafts and reconstructs cells from saved IDs.

## Touch scrolling and item dragging

Browser and native UI adapters use `ui_collection_touch_transition` from
`engine_features`. No authored component or game callback is required:

- Release over the same enabled item before moving 8 pixels to select it.
- Move at least 8 pixels before the hold completes to scroll vertically. A swipe
  never starts an item drag, even when the owner has a drag source.
- Hold for 350 ms without crossing that slop to start an item drag on an enabled
  draggable cell; moving and releasing then uses the normal typed drag/drop path.
- A released swipe coasts at at most 3 pixels/ms, with 0.004 pixels/ms² deceleration.
  Each presentation update integrates at most 50 ms; a gap above 250 ms stops
  inertia. Edges clamp without overscroll or bounce.

Only one collection gesture owns a finger at a time. Other fingers cannot steal
or cancel it. A new touch stops inertia, including when it starts on another
collection. Cancellation, focus loss, widget/source/lifetime invalidation and
load/session replacement reset the transient gesture. Wheel and keyboard input
also stop it. Scroll and selection outputs pass through the same revision-guarded
widget queue as mouse/keyboard edits. Inertia is presentation-time input, not a
simulation timer: saves contain committed anchors, never device clocks or velocity.

A custom host supplies `UiCollectionTouchObservation::from_layout` (or the
corresponding bounded report projected from its latest widget draft), a transient
`UiCollectionTouchState`, and monotonic millisecond commands. Call `Frame` while
captured/coasting; only a frame can promote a hold. A delayed first movement
without intervening frames scrolls instead of inventing a hold. Feed returned
`scroll_delta`/`select` through `UiCollectionCommand` and guarded edits. Deliver
returned drag commands in order; `UiDragCommand::Activate` promotes a captured
hold without fabricated pointer motion. Cancel only that gesture's drag pointer,
and discard both gesture and draft queues when replacing/loading the runtime.
The Wasm bridge `ui_collection_touch` bounds requests to 64 KiB and does not
advance simulation or write the world.

## Changing the source

Use `replace_ui_collection_items(widget, state, items, tick)` to prepare a new
widget and state together. The helper does not publish either value. It validates
the collection and advances the edit revision; pass the current world tick for
the receipt. Only call it when the item declaration actually changes: replacing
identical contents still advances the revision and can invalidate queued edits.

Choose the publication path for the caller:

- Outside a scheduled system, insert both values inside `Engine::edited_candidate`
  and publish the successful candidate. This checks the complete world before
  replacing the original engine.
- A scheduled game system receives `&mut EngineWorld`, not `Engine`, and cannot
  call `edited_candidate`. Clone and validate the proposed game state, then prepare
  **all** affected collection widget/state pairs before any write. Preflight the
  components and resource you will replace. In that serial callback, assign the
  prepared pairs through `get_mut` and publish the game state last, with no further
  fallible preparation between those writes. Do not publish one container and then
  prepare another. This is trusted system code, not a general rollback transaction;
  callback errors quarantine the runtime.

For a system consuming drops and projecting changed inventory contents, explicitly
order it after both `features.ui_drag` and `features.ui_widgets`, and before
`features.ui`. That preserves widget edits committed in the same tick, including
scrolling, before replacing the source. Read only `UiDragEvents` for the current
tick; validate game permissions and possession before applying a transfer.
The [inventory composition trial](../history/ui-inventory-trial.md#collection-composition-trial)
contains a complete scheduled example, including multi-container preparation.

Persistent project edits still use the normal guarded authoring operations;
the replacement helper is for runtime source changes.

Surviving selected IDs and the scroll anchor remain bound to the same items after
reordering. Missing selections disappear. A removed/disabled focus falls back to
the first enabled item; a removed anchor falls back to the start. Empty collections
have no focus, anchor or cells. An old source edit still fails even if a caller
substitutes a newer value revision. Restore validates the recorded source and IDs;
it never silently repairs or repins them.

This primitive uses fixed-height cells and equal-width columns. It does
not provide variable-height measurement, arbitrary per-cell prefabs, drag
handles with separate hit rectangles or tree expansion. Existing owner-level
UI input contracts remain in force.

## Dragging items

Add `engine.ui_drag_source@1` to the collection owner:

```json
{"payload": {"kind": "inventory_item", "value": ""}, "threshold": 8}
```

This explicitly opts all enabled cells into the existing shared drag recognizer.
`payload.kind` selects compatible `engine.ui_drop_target@1` entities. On collections,
the recognizer replaces `payload.value` with the captured item's stable ID; the
authored value is unused. No per-item ECS entities or extra DOM nodes are created.

With a mouse, a below-threshold release over the same item selects it. Crossing
the threshold starts a drag and suppresses selection. Touch uses the shared hold
arbitration below. Capture pins the owner incarnation, item
ID and collection structural hash; cell slots and DOM occupants never identify the
item. Wheel scrolling can commit a new widget revision and recycle every cell
without changing the drag. Reordering, removing or disabling items changes the
source hash and cancels capture; a queued old drop also fails at fixed-tick
admission. Disabled/read-only widgets cannot start or admit item drags.

Read `UiDragEvents` after `features.ui_drag` in the current tick. A collection event
contains `item: {id, source}` as well as the ordinary owner, target, incarnations
and drag revision. `item.source` is the collection structural hash, not its selection
or scroll revision. Retained events are historical observations. Game code owns
transfers, capacity rules and any subsequent source replacement. Targets can be
whole UI entities or opt-in collection items, described below. The stock hosts show shared transient identity captions and placement markers;
see [drag feedback](ui-drag.md#transient-feedback). Keyboard dragging and automatic
reordering are not supplied.

Save/load retains admitted events and drag revisions for exact semantic replay.
Hosts discard the active pointer gesture and queued messages on load; releasing
a pre-load pointer cannot generate another drop. Custom hosts must include the
bounded collection view and structural hash in `UiDragObservation`, or use
`UiDragObservation::from_layout`; do not substitute DOM indices or current hovered
items for the captured ID.

## Dropping onto items

Add `engine.ui_drop_target@1` to the destination collection owner:

```json
{"accepts": ["inventory_item"], "item_axis": "vertical", "disabled": false}
```

`item_axis` is optional. Omit it (or use `null`) for a whole-entity target. Choose
`vertical` for top-to-bottom placement, or `horizontal` for left-to-right placement.
Along that axis the first quarter of the full cell means `before`, the middle
half `onto`, and the last quarter `after`. The 25% boundary belongs to `onto`;
the 75% boundary belongs to `after`. Clipping limits where a pointer can hit;
it does not resize these placement regions.

On pointer release the shared Rust recognizer samples the currently visible item.
The drop event retains:

```json
{"destination": {
  "item": {"id": "sword", "source": "<collection structural hash>"},
  "placement": "before",
  "axis": "vertical"
}}
```

The existing `target` and `target_generation` identify the destination owner and
its incarnation. `item` still identifies the dragged source item. The two item IDs
are local to their respective owners; equal IDs in different collections are
valid. Within one collection the destination must be a different item, and both
observations must pin the same content and owner incarnation.

Scrolling before release samples the new occupant. Scrolling after release does
not retarget the queued drop: admission checks its saved ID/hash, not current
geometry, focus or scroll revision. Reordering/removing/disabling destination
items, replacing the owner, changing `item_axis`, or making the destination widget
disabled/read-only rejects stale input at the fixed tick. Source guards still apply
independently. Historical events survive save restoration without resampling or
repinning their destinations, even when the destination no longer exists.

Empty space, disabled cells and the dragged item itself do not accept item drops.
An incompatible top surface blocks lower targets. Empty collections have no item
destination: author a separate whole-entity target if game rules allow insertion
into an empty container. The engine never inserts, deletes or rearranges items.

Custom compact hosts send `UiDragCell` values (ID, local rectangle, disabled flag)
only for source hit testing and release-time destination hit testing. Motion needs
no cell labels or item declarations. The Wasm request byte limit is 16 MiB.
Shared validation caps reports at 1,024 UI owners and 128 cells per collection.

## Repeatable checks

Build both examples with `bundled-arena`. Their checkpoints must match the
stock SDK browser factory as well as each other. Reuse the SDK target
directory and limit Cargo concurrency.

```sh
cargo test -p engine_features --test it --locked -j2 -- ui_collection:: ui_collection_presentation:: ui_collection_touch:: ui_drag:: ui_drop_items:: ui_widgets:: ui_layout::
cargo test -p engine_desktop --features native --lib native_ui --locked -j2
cargo build -p engine_runtime --features bundled-arena --example ui_collections --locked -j2
cargo build -p engine_runtime --features bundled-arena --example ui_collections --target wasm32-unknown-unknown --release --locked -j2
node scripts/check-ui-collections.mjs test-results/collections-parity --gzip-snapshots
cargo build -p engine_cli --locked -j2
CARGO_BUILD_JOBS=2 ./scripts/build-web.sh
node scripts/check-ui-collections-browser.mjs --proof test-results/collections-parity --output test-results/collections-browser
```

Use fresh output directories. The first check extends the existing UI lab in
memory. It compares full native/Wasm checkpoints and collection reports,
including save continuation, source replacement, scrolling during a drag,
stale queued drops, destinations and placement. Omit `--gzip-snapshots` to
keep the results as plain JSON. Either way, keep `report.json` with the traces.

The browser check reads the passing report, verifies the full native trace
against `proof_sha256` when recorded and sends just the scenes and named
checkpoints to the page. Compare `proof_bytes` and `browser_input_bytes` for
the sizes of the compact JSON before and after that selection. Each backend's
`resource_reads` counts event queries and the snapshots used to verify them.
WebGPU and WebGL exercise real touch taps, swipes, inertia, hold-drops,
cancellation, source replacement and save/load resets. Native adapter tests
exercise RGBA painting and device routing. Window acceptance follows
[the native player contract](../guides/native-player.md).

The [item drag acceptance record](../evidence/ui-collection-drag-acceptance.json) pins the
expanded fixture's source and evidence. Native window acceptance remains separate
from adapter tests and exact native/Wasm simulation parity.

The [item destination acceptance record](../evidence/ui-item-destinations-acceptance.json) records
the extended fixture and the separate native window acceptance status.

The [touch scrolling acceptance record](../evidence/ui-touch-scroll-acceptance.json) records the shared gesture cases, browser touch checks and separate native host follow-up. Desktop window checks do not establish native touch support.

The [cell presentation acceptance record](../evidence/ui-cell-presentation-acceptance.json) records
rich cell rendering, dormant image export, save restoration and the separate native
window acceptance status.
