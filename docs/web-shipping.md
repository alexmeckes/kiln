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
| Chrome | `playtest-panel.js`, `playtest.css`, `progress-panel.js`, `progress-cloud*.js` | `ship/ship.js`, `ship/ship.css` |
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
and a Restart button that reloads the page. WEB-2 makes boot restore from the last
good save.

**Throttle.** Hidden pages draw nothing and tick nothing: the browser stops
`requestAnimationFrame`, and `draw()` admits no simulation time while
`document.hidden`. On return the existing `resetClock('visibility', true)` prevents a
catch-up burst. The shell does not change this; PX-16 adds the pacer's
`requestAnimationFrame` policy.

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
}
```

It returns `{ fatal(error), setSplash(visible), fit() }`. `fit()` applies the backing
store once the renderer exists; the observer applies it afterwards. `mountShip` also
replaces `host.projectWorldPoints` (see Layout), so it must run before the first frame. WEB-2 adds
`persistence` to `api` and WEB-6 adds `platform`; neither renames a key.

## Checks

- `node scripts/check-ship-shell-host.mjs` (in `npm run test:host`): the backing-store
  function, observer, splash, fatal screen, audio, back hook and `player.js` in both
  shells against DOM mocks, with the dev panels absent from the loaded export.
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
- `node scripts/verify-player.mjs --export DIR --output NEW_DIR --backend both`:
  readiness, build identity, frames and ticks on both backends. It refuses a scene-only
  export (`application_build` is null, so there is no `build_id`), which includes every
  `prepare-mobile-fixture.py` fixture. Export an application project instead, such as
  `examples/workshop-game`, with `engine export --shell ship`; the first export builds
  the project and takes several minutes.

## Not verified

The device-pixel box and backing store on physical phones (the Playwright figures above
come from emulated ratios), the sentinel on physical Chrome and Safari history
behaviour, back with a focused native widget (the Arena fixtures have none), world
anchors on a device with real safe-area insets (the host test checks the conversion
against mocked boxes), and audible output. Neither the DOM mocks nor the Playwright
runs establish them.
