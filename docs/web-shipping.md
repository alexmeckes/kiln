# Web shipping shell

`engine export --target web --shell ship --project P --scene S --web WEB --output NEW`
writes the shipping player described in [mobile hosts](mobile-hosts.md#webview-host):
no development navigation, playtest or progress panels, safe-area insets on the DOM
UI, first-tap audio, a back hook, a splash until the first rendered frame, a fatal
screen and a canvas backing store at full device resolution. `--shell dev` (the
default) is the development player, unchanged. `--shell ship` is refused for every
other target; packaged desktop and mobile apps embed the dev player.

The same `player.js` runs both shells. The page selects the shell with
`<html data-shell="ship">`; stepping, clocks, saves and input are the same code, and
`window.enginePlayer` keeps every key in both shells.

## Payload

| | dev | ship |
| --- | --- | --- |
| `index.html` | `player.html` | `ship/index.html` |
| Chrome | `playtest-panel.js`, `playtest.css`, `progress-panel.js`, `progress-cloud*.js` | `ship/ship.js`, `ship/ship.css`, `ship/persistence.js` |
| Shared | `player.js`, `player.css`, `player-runtime.js`, `playtest-recorder.js`, the `game-host*` modules, `pkg/` | the same |

`playtest-recorder.js` stays because every tick goes through
`playtest.recorder.step(simulation, input)`; under `ship` the player creates the
recorder without a panel, so WEB-6 can replay its frames. The export manifest gains
`"shell": "ship"`; dev manifests are byte-identical to before. `web/ship/index.html`
uses the export layout's relative paths, so it is not served in place from `web/`.

## Behaviour

**Layout.** The canvas fills the layout viewport, including the notch and home
indicator areas (`viewport-fit=cover`). `#game-ui` is inset by
`env(safe-area-inset-*)`; `GameHostUi` lays out inside that element's own box, so
every control stays clear of the cutouts (padding would not move absolutely
positioned children). There are no scrollbars, no text selection, no pinch zoom
(`user-scalable=no`, `touch-action: none`, a `gesturestart` cancel for Safari) and
`overscroll-behavior: none`. A test or wrapper may override an inset with the custom
properties `--ship-inset-top|right|bottom|left` on `:root`.

World anchors stay aligned with the full-bleed canvas. The renderer projects an
`engine.ui_world_anchor@1` target to canvas-normalised coordinates, but the Rust layout
scales them by the inset layer's own box, which would shift every label by the inset.
`mountShip` wraps `host.projectWorldPoints` so each projected `[x, y, depth]` is
converted to safe-area UI coordinates (the canvas position, minus the layer's origin,
over the layer's size), measured on every call so rotation needs no re-mount. A label
may fall outside `0..1`; depth passes through. This is the "converted to safe-area UI
coordinates" step of [world-anchored UI](mobile-hosts.md#world-anchored-ui).

**Backing store.** `canvas.width × canvas.height` is the device-pixel content box
(`ResizeObserver` `devicePixelContentBoxSize` where supported, otherwise
`round(css × devicePixelRatio)`), each axis clamped by the renderer's
`max_texture_dimension`. It is re-applied on every resize and `devicePixelRatio`
change. This replaces the dev player's `min(devicePixelRatio, 2)` cap (EI-034) for the
ship shell: games with `render_pipeline.pixel` get their
[integer fit](pixel-presentation.md#integer-fit) from the renderer and need the real
device size. The compositor's snapped box matters where css size times the ratio is
fractional: it is the whole number of device pixels the canvas covers, so the canvas
maps 1:1 to the screen.

Measured in Playwright: Chromium reports the box, and the backing store is 1170 × 2532
at 390 × 844 css pixels and DPR 3, and 1082 × 2402 at 412 × 915 and DPR 2.625 (the
canvas box snaps to 412.19 × 915.05 css pixels). WebKit has no
`devicePixelContentBoxSize`; it takes the fallback, 1170 × 2532 at DPR 3. Chromium's
CDP device-scale emulation (Playwright's `deviceScaleFactor` on its own) sets
`devicePixelRatio` but reports the device-pixel box at css size, which would give a
css-sized backing store (EI-095), so `check-ship-shell.mjs` launches Chromium once per
ratio with `--force-device-scale-factor`. Its expected size is css size times
`devicePixelRatio` (within 1 px of snapping), never the observer's own value.

**Audio.** The first `pointerdown`, `pointerup`, `touchend` or `keydown` calls
`host.unlockAudio()`. Touch input only counts as a user activation at
`pointerup`/`touchend`, hence the wider list. Any later gesture resumes a context the
platform suspended or interrupted (an incoming call). `visibilitychange` to hidden
stops voices; to visible it resumes a suspended context. Failures go to
`host.reportAudio` and never reach the simulation.

**Back.** After the first user activation the shell pushes one history sentinel
(Chrome skips entries pushed before an activation, so it is not pushed at load). A
`popstate` while `uiConsumesBack()` delivers Escape to the host (`sendBack()` dispatches
the `keydown`/`keyup` the keyboard produces, on the focused element, so a focused native
widget cancels its pending edit first) and pushes the sentinel again; with
nothing to consume, the shell calls `history.back()` once more, so one back press
leaves. `uiConsumesBack()` mirrors `GameHostUi.keyDown`: a modal is active, or the UI
is enabled and a navigation element is focused or scrolling. No game-specific back
action is invented; a modal that has no close action still swallows Escape, as it does
on a keyboard.

**Splash.** `#splash` (background from `ship.css`, the scene label once known) stays
until the first frame the renderer submitted after the first simulation install,
which is when `enginePlayer.ready` resolves.

**Fatal.** Any `fail(error)` shows `#fatal` with the message (600 characters at most)
and a Restart button. Restart makes both saves current (`persistence.flush('fatal')`,
waiting at most 1.5 s), then reloads the page even when that flush failed, and boot
restores from the last good save ([Persistence](#persistence)). After a Wasm trap
(`wasm32-unknown-unknown` aborts on panic) every later call on the simulation throws, so
that flush writes nothing and the last completed save is the one restored.

**Throttle.** Hidden pages draw nothing and tick nothing: the browser stops
`requestAnimationFrame`, and `draw()` admits no simulation time while
`document.hidden`. On return the existing `resetClock('visibility', true)` prevents a
catch-up burst. The shell does not change this; PX-16 adds the pacer's
`requestAnimationFrame` policy.

## Persistence

The ship shell keeps a player's game across reloads, tab closes and builds
(`web/ship/persistence.js`, `ShipPersistence`). `player.js` creates it under
`data-shell="ship"` and boots through `persistence.restore()` instead of `restart()`; the
dev player keeps its manual buttons and is unchanged.

**Storage.** The `rust-engine-saves` database, keys under `ship:<app_id>:`. Web exports
carry no app id yet, so the id is `manifest.app_id` when present and otherwise the
directory the page is served from (two builds served at one path share their saves);
WEB-4's wrapper supplies a real one.

| Name | Holds |
| --- | --- |
| `resume` | the exact checkpoint, `simulation.save_game('resume')` |
| `progress:<game_id>:0..2` | a ring of durable progress envelopes through `ProgressSlots` with revision guards; the newest has the latest `updated_at` (written with the bytes, since the envelope has no saved time), then the highest save generation, then ring order. The next write goes to the slot after the newest |
| `quarantine:0..1` | `{reason, detail, from_slot, quarantined_at, bytes, json}`: a record that failed, its text unaltered; never deleted or overwritten |
| `foreign:<game_id>:<n>` | a progress ring that belonged to another game |
| `superseded:<build>` | the exact slot of an older build, one copy per build |
| `archive:<time>:<slot>` | records Start new set aside |
| `ship-meta` | `{save_generation per slot, ring_next, build_id, recovery_resolved}`, written in its own transaction after a pass's records: a copy that lags them (the page ended in between) never decides which ring entry is newest |

A game without a `ProgressContract` has the exact slot only.

**Restore** (`restore()` resolves `{source: 'resume' | 'progress' | 'fresh' | 'recovery', slot?, tick?, storage?, error?}`):

1. The exact `resume` slot, when its simulation identity (the fields `restored_candidate`
   and the session restore compare: engine version, catalog hash, scene or world revision)
   equals the build's and its save generation is at least every progress entry's.
2. Otherwise each ring entry, newest first: `prepare_progress`, then `progress_candidate`
   with the preparation hash. A ring entry whose envelope has another `game_id` moves the
   whole ring to `foreign:*` and starts fresh, without the recovery screen.
3. Otherwise a fresh game.

An exact slot written by another build is *superseded*, not a failure: it is not
quarantined, it stays where it is, and one copy per build is kept in `superseded:*`
because the first exact autosave overwrites the slot. A record that does fail (unreadable,
not a save, fails validation or reconstruction) moves to a free `quarantine` slot in one
transaction and the next candidate is tried. A failure while both slots are taken stops
the restore: nothing moves, autosave stays off and `restore()` resolves `recovery`. A
candidate that fails for a reason outside the record (its assets could not be fetched, a
committed install fault) rejects the restore, because the record says nothing about it.

Storage is never a reason for the game not to start. If IndexedDB cannot be opened, read or
written (a private window, blocked site data, a full quota), or `crypto.subtle` is missing
(an insecure origin: revisions are SHA-256 digests), `restore()` and `retry()` still resolve,
with the game already installed (the restored candidate when the fault came after it was
installed, otherwise the fresh game), `storage: 'unavailable'` and the `error`, and autosave
stays off for the session. A missing `crypto.subtle` is treated that way before any record is
read. Once storage has faulted nothing more is quarantined, superseded or written, so a
record that could not be examined is never replaced; the next boot tries again.

**Recovery screen** (`#recovery`, `ship.js`): Retry runs `restore()` again; Export
downloads every record under the app as one `engine-ship-export` JSON file through an
`<a download>` the shell clicks; Start new moves the live slots to `archive:*`, records
`ship-meta.recovery_resolved`, starts a fresh game and turns autosave on. Nothing is
deleted or overwritten silently.

**Autosave.** `persistence.tick(activeMs)` is called by the frame loop after the fixed
steps of a frame with the milliseconds that frame admitted while visible and playing;
paused, hidden and loading frames pass 0. Every 10 s of active time the exact slot is
written, every 60 s the next ring slot too (one pass, one generation, so a reload after a
pass restores exactly); `flush(reason)` writes both now on `visibilitychange` to hidden and
`pagehide`, before the fatal screen reloads, and later for PS-8. `pagehide` is best
effort: the browser may end the page first, so hidden is the reliable trigger. A write in
flight is never doubled (the timer stays due and the next frame retries), a `flush` queues
behind it, and nothing is captured while a player operation replaces the simulation.
Serialization (`save_game`, `save_progress`) happens synchronously inside `tick` and
`flush`, never inside a step and never from a database callback; it only reads the
simulation, so a replay hash is the same with autosave on or off. Neither throws into its
caller: a pass that cannot read the simulation (after a trap) fails, and `flush` resolves
`{reason, exact: null, progress: null, error}`.

**Durability.** `SaveSlots` requests `durability: 'strict'` for every readwrite
transaction, through the database handle it gives its callers (so `ProgressSlots` is
covered; the handle is the opened `IDBDatabase` itself with only its `transaction`
shadowed, so `close()` and the rest still work), and resolves a write only at the
transaction's `oncomplete`. A browser that does not know the option ignores it.
`persistence.on('progressCommitted', ({slot, generation, tick}))` fires only after a
progress write completed; PS-8 connects it to `PlatformHost::committed`. The exact slot is
never the commit basis.

`window.enginePlayer.progress().persistence` (ship only) reports the state: `enabled`,
`source`, `restored_tick`, `recovery`, `game_id`, `pending` (autosave passes in flight),
write counts and the last write's latency and tick. A pass is the exact and progress
writes plus `ship-meta`; its `ok` counts, latency and tick advance in the same step that
lowers `pending`, only after all of them completed, so a reader that sees a new `ok` is
not looking at a write still in flight.

Measured in Playwright (Chromium 155 and WebKit 26.6, WebGL2, 390 x 844 at DPR 2, ship
exports of the action game before and after its progress migration): the first exact
autosave captures at tick 600, 9.95 s of active time after boot (10.2 s of wall time),
and its write completes in 123 ms in Chromium and 130 ms in WebKit (5 ms and 8 ms on the
small Arena fixture). Every readwrite transaction requests `strict`, and both browsers
report `transaction.durability === 'strict'`, so WebKit honours the hint at the API level;
whether either browser then flushes to the disk is not observable from a page. A restored
exact slot re-saves to the same checkpoint hash; the third failure leaves all five stored
records byte for byte; a build swap restores through the migration, keeps the old exact
save in `superseded:*` and writes schema-2 progress next.

## `mountShip(api)`

`player.js` imports `ship/ship.js` only under `data-shell="ship"` and calls it once.
`ship.js` imports nothing and receives everything through `api`:

```js
{
  canvas, uiRoot, host,  // host.projectWorldPoints is wrapped for the inset layer
  ready,            // Promise<{ label }>: the scene is known
  firstFrame,       // Promise: first frame after the first install (rejects on a fault)
  restart(),
  audio: { unlock(), stop() },
  uiConsumesBack(), sendBack(),
  display: { limit(), apply(width, height) }, // limit() is 0 until the renderer exists
  persistence,      // optional ShipPersistence: the recovery screen and the fatal flush
}
```

It returns `{ fatal(error), setSplash(visible), fit() }`. `fit()` applies the backing
store once the renderer exists; the observer applies it afterwards. `mountShip` also
replaces `host.projectWorldPoints` (see Layout), so it must run before the first frame. `api.persistence`
(WEB-2) is the object of [Persistence](#persistence); WEB-6 adds `platform`; neither renames a key.

## Checks

- `node scripts/check-ship-shell-host.mjs` (in `npm run test:host`): the backing-store
  function, observer, splash, fatal screen, audio, back hook and `player.js` in both
  shells against DOM mocks, with the dev panels absent from the loaded export.
- `node scripts/check-ship-persistence-host.mjs` (in `npm run test:host`): the real
  `SaveSlots` and `ProgressSlots` on a fake IndexedDB under a fake simulation: strict
  durability on every readwrite transaction, each restore branch, quarantine order and
  the third failure, foreign game ids, Retry, Export and Start new, autosave timing on a
  fake clock, no capture inside a step, the replay hash with autosave on and off, the
  recovery screen and fatal flush in `ship.js`, and Restart after a trapped simulation
  (one reload, no flush throws).
- `cargo test -p engine_cli --lib -- export project::payload_tests`: both payload
  sets, the manifest, and the refusal for non-web targets.
- `node scripts/check-ship-shell.mjs --export DIR --output NEW_DIR`: Playwright on
  WebGL2 and WebGPU at phone viewports with emulated safe areas (no nav, insets,
  canvas size, audio unlock, throttle, back, splash, fatal), plus WebKit. Chromium runs
  once per pixel ratio with `--force-device-scale-factor` (see Backing store). The
  throttle case checks `draw()`'s hidden gate with `requestAnimationFrame` running, then
  stubs `requestAnimationFrame` to stand in for a backgrounded page and checks the first
  visible frame runs at most the 4-tick clamp. The back case
  with a modal open runs only with `--modal-export DIR`, a ship export of
  `scripts/prepare-mobile-fixture.py --modal`. Needs the developer installs I-3
  (wasm-bindgen) and I-4 (Playwright browsers).
- `node scripts/check-ship-persistence.mjs --game-upgrade DIR --web WEB --output NEW_DIR
  [--backend webgl|webgpu] [--browser chromium,webkit]`: Playwright on two ship exports of
  an application whose progress contract changes between builds (DIR is the output of
  `scripts/check-progress-upgrade.py`; the check exports its project twice). Cases:
  `reload_exact`, `autosave_10s`, `hidden_saves`, `strict_durability`,
  `corrupt_quarantined`, `third_failure_recovery`, `start_new_keeps_data`,
  `fatal_restart_restores`, `two_build_migration` and `autosave_determinism` (a recorded
  input sequence on a synthetic clock reaches the same state hashes with autosave working
  and with storage broken). `--export DIR` runs a single ship export instead (no build
  swap; a game without a progress contract exercises the exact slot only). It writes
  `recovery-<browser>.png`, `fatal-<browser>.png` and `report.json`.
- `node scripts/verify-player.mjs --export DIR --output NEW_DIR --backend both`:
  readiness, build identity, frames and ticks on both backends. It refuses a scene-only
  export (`application_build` is null, so there is no `build_id`), which includes every
  `prepare-mobile-fixture.py` fixture. Export an application project instead, such as
  `examples/workshop-game`, with `engine export --shell ship`; the first export builds
  the project and takes several minutes.

## Not verified

IndexedDB durability across a real power loss or process kill (the strict hint is
requested and its report recorded per browser; neither the fake database nor Playwright
establishes that data reached the disk), persistence in a Capacitor WebView (WEB-4), two
tabs on one origin (they share the store and the last writer wins), and the physical
behaviour of `pagehide`. The device-pixel box and backing store on physical phones (the Playwright figures above
come from emulated ratios), the sentinel on physical Chrome and Safari history
behaviour, back with a focused native widget (the Arena fixtures have none), world
anchors on a device with real safe-area insets (the host test checks the conversion
against mocked boxes), and audible output. Neither the DOM mocks nor the Playwright
runs establish them.
