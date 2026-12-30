# Controllers, player ownership and input preferences

Controllers feed the existing Rust input mapper and logical action contexts.
Native desktop uses gilrs; the browser observes the Gamepad API. Device identity,
connection generations, player claims, UI focus and physical output are host
state. Accepted logical input remains recordable and replayable.

## Naming an action in a scripted game

`kiln discover --kind action` shows the actions in the current scene. You can
introduce a new name in an `engine.input_map@1` binding. For example, this
entry in `bindings` registers `flare` in a scripted game.

```json
{"kind":"keyboard","code":"KeyF","action":"flare","value":1}
```

Scripts can read `input_pressed("flare")`. Logical replays send
`{"actions":{"flare":1}}`. To check the binding itself, use a separate scenario
with `"device_inputs":[{"sample":{"keys":["KeyF"]}}]` in place of `actions`.
Keep the action name stable across scripts, bindings and replay files.

## Explicit player bindings

Use `gamepad_player_button` and `gamepad_player_axis` in `engine.input_map@1`
when a controller belongs to a player:

```json
{
  "bindings": [
    {"kind":"gamepad_player_button","player":0,"button":0,"action":"jump"},
    {"kind":"gamepad_player_axis","player":0,"axis":0,"action":"move",
     "deadzone":0.2,"scale":1}
  ]
}
```

The host must explicitly claim a connected controller for that player. There are
eight connection slots and eight player slots. One controller may claim one
player, and a player may have one controller. Disconnect releases the claim;
reconnecting never silently inherits it. Stale connection generations cannot
submit samples or control output. This is local device ownership, separate from
network ownership or game entity ownership.

Legacy `gamepad_button` and `gamepad_axis` continue to address device slots.
They do not provide player ownership. Empty device slots remain empty instead
of shifting the remaining devices. Device identifiers are not portable saved
player identities.

Buttons use the standard browser layout: south/east/west/north at 0–3, shoulders
at 4–5, triggers at 6–7, back/start at 8–9, stick buttons at 10–11, D-pad at
12–15, home at 16. Axes 0–3 are left X/Y and right X/Y, with positive Y down.
The existing mapper applies authored deadzones and scales.

Connection, claim, focus/reset and load boundaries require neutral controls
before a held sample can be accepted. Neutral means every button is at most
0.01 and every axis has absolute value at most 0.1; the qualifying sample is
suppressed, and later samples use the authored deadzone. Logical input contexts retain their own
saved release barriers and buffered edges; see [input contexts](input-contexts.md).
Host device state is never reconstructed by replaying an old physical connection.

## Rebinding and preferences

`InputPreferences` is a versioned, bounded host preference document. An override
names its map and binding index, includes the complete expected authored binding,
and supplies a replacement. The action name must remain unchanged. Validation
stages the whole candidate before publication; stale expected bindings, duplicate
overrides and invalid controls reject the edit. Conflict reports identify both
binding locations; intentional sharing is permitted. Map indices refer to the
current ordered map list, rather than persistent entity identities. Hosts must
clear preferences or obtain a fresh observation if that list is reorganized,
even when two maps contain identical bindings.

Preferences do not mutate the authored scene or enter exact simulation saves.
Store them under the application's identity. Changes to authored maps may make a
stored override stale; surface that error and obtain a new authoring observation
instead of silently applying it to another binding. Rebinding resets captured
input so a control held during the edit cannot become a new press.

The public Rust helpers are `apply_input_preferences`, `ControllerSlots`,
`ControllerConnection`, `InputPreferences` and `BindingOverride`, re-exported
from `engine_features::input`. Browser hosts expose controller state, explicit
claim/release and preference operations through `GameHost` and the standalone
player API. Native preferences use application-scoped storage.

Browser preferences use origin-local `localStorage`, with an application/path
scope in the key. A fixed-origin web export retains them across reloads. The
WebView shell's changing loopback origin does not provide cross-port preference
persistence; native desktop uses its separate app-scoped file. The stock native
player exposes a guarded rebinding API for embedded hosts, not a settings screen.

## Controller UI and feedback

Controller navigation uses existing UI focus and guarded widget edits. Device
repeat is a UI observation; it does not manufacture repeated gameplay action
edges. Controls consumed by a focused menu remain suppressed until release when
focus leaves the menu.

A fresh Start press is the stock hosts' explicit join gesture, selecting the
first free player slot. Host APIs can instead choose a player explicitly. D-pad
or stick navigation, south-button confirm and east-button cancel use the existing
UI focus; native Start enters focus. Joining does not persist a hardware claim
through disconnects.

Install `ControllerFeedbackPlugin` to let game systems call
`request_rumble(world, owner, player, strong, weak, duration_ms)`. The owner is an
entity lifetime, including its incarnation. Intensities are finite 0–1, duration
is at most 5,000 ms, and the producer retains 32 intent records. Hosts detect a
lost cursor explicitly and resynchronize without replaying historical effects.
Feedback is optional device output: completion never changes simulation state.

Hosts resolve the player's current claim, maintain at most one effect per
controller, and stop it on disconnect, suspension, reset, restore or owner
expiry. Saved intent history does not replay on load: a newly admitted host
baselines its cursor and cancels old output. Unsupported device feedback remains
observable. The gilrs backend does not support macOS rumble; Windows and browser
output depend on the actual controller and API capability. For checkpointed
deterministic rumble envelopes (`engine.haptics_state@1` / `RumblePattern`),
see [Procedural SFX/Foley, deterministic hitstop and gamepad haptics](game-feel-foley.md#deterministic-gamepad-haptics-enginehaptics_state1).

## Scope and evidence

This slice targets native macOS/Windows and the browser. Mobile hosts still reject
controller bindings; target-aware project diagnostics preserve that distinction.
No Linux packaging support, automatic persistent hardware matching or physical
controller certification is implied.

The small native player fixture injects standard controller observations through
the host adapter, then compares complete logical traces and save continuation
with Wasm. Browser checks exercise the shipped host with controlled Gamepad API
observations. These are automated integration checks, not physical controller or
audible/tactile hardware evidence. Physical controller testing was explicitly
excluded from this task.

Recorded acceptance covers 100 focused Rust
tests, 43 host checks, exact native/Wasm continuation, real Chromium integration
and macOS native/WebView save/relaunch. It describes the recorded source hashes,
not untested controllers or other operating systems.

```sh
cargo test -p engine_features --test it --locked -- controllers::
node scripts/check-controllers.mjs test-results/NEW-CONTROLLER-PARITY
cargo build -p engine_cli --locked
./scripts/build-web.sh
npm run test:host
node scripts/check-controller-input-browser.mjs test-results/NEW-CONTROLLER-BROWSER
python3 scripts/check-native-player.py --output test-results/NEW-CONTROLLER-NATIVE
cargo clippy -p engine_desktop --features native --all-targets --locked -- -D warnings
```

The helpers reuse the SDK build cache. Keep reports and saves; do not copy
compiler outputs into evidence. See [storage discipline](../guides/build-storage.md).
