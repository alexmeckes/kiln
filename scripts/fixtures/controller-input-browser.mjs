import init, { initialize, default_scene_json, WasmSimulation } from '/pkg/engine_web.js';
import { GameHost } from '/game-host.js';
await init();
initialize();
const scene = JSON.parse(default_scene_json());
for (const entity of Object.values(scene.entities)) delete entity.components['engine.input_map@1'];
const binding = { kind: 'gamepad_player_button', player: 0, button: 0, action: 'move_x' };
Object.values(scene.entities)[0].components['engine.input_map@1'] = { bindings: [binding] };
const ui1 = 'e1000000-0000-4000-8000-000000000001';
const ui2 = 'e1000000-0000-4000-8000-000000000002';
for (const [id, y] of [
  [ui1, 10],
  [ui2, 60],
])
  scene.entities[id] = {
    label: 'Controller navigation',
    parent: null,
    components: {
      'engine.ui@1': {
        color: [1, 1, 1, 1],
        background: [0, 0, 0, 1],
        anchor: 'top_left',
        z_index: 1,
        fit_viewport: false,
        kind: 'button',
        text: 'Confirm',
        action: 'move_z',
        rect: [10, y, 100, 30],
        font_size: 16,
        visible: true,
      },
    },
  };
let runtime = new WasmSimulation(JSON.stringify(scene), 1);
let pads = [];
Object.defineProperty(navigator, 'getGamepads', { value: () => pads });
let host = new GameHost(document.querySelector('canvas'), document.querySelector('#ui'));
host.configure(scene);
host.enabled = true;
// Exercise the actual Wasm i64 cursor bridge even without the optional producer.
host.updateControllerFeedback(runtime, true);
host.configureInputPreferences('controller-browser-fixture');
const set = (button = null, id = 'controlled') => {
  pads = [
    {
      index: 5,
      id,
      connected: true,
      mapping: 'standard',
      axes: [0, 0],
      buttons: Array.from({ length: 16 }, (_, index) => index).map((index) => ({
        value: index === button ? 1 : 0,
      })),
    },
  ];
};
const input = () => host.input(runtime).actions.move_x || 0;
const check = (value, expected, label) => {
  if (value !== expected) throw new Error(`${label}: ${value} !== ${expected}`);
};
set();
input();
check(host.controllerState()[0].slot, 5, 'sparse physical index');
host.claimController(5, 0);
input();
set(0);
check(input(), 1, 'explicit player claim');
set();
input();
host.renderUi(scene, runtime);
check(host.ui.report.focus_order.includes(ui1), true, 'Rust resolves controller UI focus');
set(8);
input();
check(Boolean(host.ui.focused), true, 'View enters UI navigation');
set();
input();
set(13);
input();
check(host.ui.focused, ui2, 'Dpad moves focus');
set();
input();
set(0);
const uiInput = host.input(runtime);
check(uiInput.actions.move_x || 0, 0, 'UI confirm never leaks into gameplay mapping');
check(uiInput.actions.move_z || 0, 1, 'UI confirm activates focused button');
host.ui.leaveFocus();
check(input(), 0, 'closing UI retains consumed held-button barrier');
set();
input();
set(0);
check(input(), 1, 'fresh gameplay press after closing UI');
const prefs = {
  version: 1,
  overrides: [{ map: 0, binding: 0, expected: binding, replacement: { ...binding, button: 1 } }],
};
host.setInputPreferences(prefs);
check(input(), 0, 'held rebind release barrier');
set();
input();
set(1);
check(input(), 1, 'shared guarded rebind');
const checkpoint = runtime.checkpoint_json();
host.reset();
host = new GameHost(document.querySelector('canvas'), document.querySelector('#ui'));
host.configureInputPreferences('controller-browser-fixture');
check(
  JSON.stringify(host.inputPreferences),
  JSON.stringify(prefs),
  'fresh host reloads preferences from localStorage',
);
runtime.free();
runtime = WasmSimulation.from_checkpoint(JSON.stringify(scene), checkpoint);
host.configure(scene);
host.enabled = true;
check(input(), 0, 'restore held control suppression');
check(host.controllerState()[0].player, null, 'restore never inherits claim');
host.claimController(5, 0);
set();
input();
set(1);
check(input(), 1, 'preferences survive restore outside checkpoint');
const old = host.controllerState()[0].generation;
host.controllers.disconnect(5);
set(null);
input();
check(host.controllerState()[0].generation > old, true, 'same-id replacement generation');
check(host.controllerState()[0].player, null, 'replacement never inherits player');
set(9);
input();
check(host.controllerState()[0].player, 0, 'fresh Start joins first free player');
check(document.activeElement, document.querySelector('canvas'), 'Start focuses player canvas');
set();
input();
set(1);
check(input(), 1, 'joined controller routes after release');

window.controllerResult = {
  passed: true,
  checks: [
    'sparse index',
    'explicit player claim',
    'guarded persistent rebinding',
    'restore release barrier',
    'same-id hotplug generation',
    'Rust UI focus, Dpad/confirm consumption and close release barrier',
    'fresh host localStorage preference reload',
    'fresh Start gesture joins first free player and focuses canvas',
  ],
  scope:
    'Real Chromium and Wasm input mapping with controlled Gamepad API observations; no physical controller or motor evidence.',
};
runtime.free();
