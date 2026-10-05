// Independent project's real native application versus its real Wasm application.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const project = fileURLToPath(new URL('../', import.meta.url));
const status = JSON.parse(readFileSync(resolve(project, '.engine/build-status.json'), 'utf8'));
assert.equal(status.status, 'ready', 'Build the independent project before running conformance');
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(status.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
const source = JSON.stringify(
  JSON.parse(readFileSync(resolve(project, 'scenes/main.scene.json'), 'utf8')),
);
const hashes = [];
for (const name of ['launch', 'aim', 'idle']) {
  const requestPath = resolve(project, `tests/${name}.scenario.json`);
  const request = JSON.parse(readFileSync(requestPath, 'utf8'));
  const envelope = JSON.parse(
    execFileSync(status.native, ['scenario', '--project', project, '--request', requestPath], {
      maxBuffer: 32 * 1024 * 1024,
    }),
  );
  assert.equal(envelope.ok, true, JSON.stringify(envelope));
  assert.equal(envelope.result.passed, true, JSON.stringify(envelope.result.assertions));
  const simulation = new WasmSimulation(source, request.seed);
  try {
    for (let tick = 0; tick < request.ticks; tick++)
      simulation.action_step(1, JSON.stringify(request.actions[tick] || { actions: {} }));
    const actual = JSON.parse(simulation.state_json());
    assert.deepEqual(
      actual,
      envelope.result.snapshot,
      `${name}: complete native/Wasm state differs`,
    );
    hashes.push({ name, tick: actual.tick, state_hash: actual.state_hash });
  } finally {
    simulation.free();
  }
}
const original = new WasmSimulation(source, 17),
  restored = new WasmSimulation(source, 99);
try {
  original.action_step(1, '{"actions":{"launch":1}}');
  original.action_step(22, '{"actions":{}}');
  const save = JSON.stringify(JSON.parse(original.save_game('Mid-flight conformance')));
  restored.load_game(save);
  original.action_step(100, '{"actions":{}}');
  restored.action_step(100, '{"actions":{}}');
  assert.deepEqual(
    JSON.parse(original.state_json()),
    JSON.parse(restored.state_json()),
    'Save/JSON/restore continuation differs',
  );
  const keyboard = JSON.parse(original.map_input(JSON.stringify({ keys: ['KeyA', 'Space'] })));
  assert.equal(keyboard.actions.aim, -1);
  assert.equal(keyboard.actions.launch, 1);
  const gamepad = JSON.parse(
    original.map_input(JSON.stringify({ gamepads: [{ buttons: [1], axes: [0.1] }] })),
  );
  assert.equal(gamepad.actions.aim || 0, 0);
  assert.equal(gamepad.actions.launch, 1);
} finally {
  original.free();
  restored.free();
}
console.log(
  JSON.stringify(
    {
      ok: true,
      project: 'Kinetic Workshop',
      checks: [
        'native/Wasm complete game and physics state',
        'browser-normalized scene',
        'save JSON roundtrip and mid-flight continuation',
        'keyboard/gamepad input mapping',
      ],
      hashes,
    },
    null,
    2,
  ),
);
