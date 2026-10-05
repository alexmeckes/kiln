// Replay the checked-in game scenarios through both independently built runtimes.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const project = fileURLToPath(new URL('../', import.meta.url));
const status = JSON.parse(readFileSync(resolve(project, '.engine/build-status.json'), 'utf8'));
assert.equal(status.status, 'ready', 'Build Lumen Tactics before running conformance');
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(status.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
// Match a browser transport: JSON parse/stringify may normalize numeric spelling.
const source = JSON.stringify(
  JSON.parse(readFileSync(resolve(project, 'scenes/main.scene.json'), 'utf8')),
);
const hashes = [];
for (const name of ['movement', 'combat', 'restart', 'campaign', 'defeat']) {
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
  original.action_step(
    1,
    JSON.stringify({ actions: { pointer_x: -3.5 / 16, pointer_y: 0.5 / 16, pointer_press: 1 } }),
  );
  original.action_step(1, '{"actions":{}}');
  const movementSave = JSON.stringify(JSON.parse(original.save_game('Moving Vanguard')));
  restored.load_game(movementSave);
  original.action_step(8, '{"actions":{}}');
  restored.action_step(8, '{"actions":{}}');
  assert.deepEqual(
    JSON.parse(original.state_json()),
    JSON.parse(restored.state_json()),
    'Mid-motion save continuation differs',
  );
  original.action_step(1, '{"actions":{"end_turn":1}}');
  original.action_step(25, '{"actions":{}}');
  restored.load_game(JSON.stringify(JSON.parse(original.save_game('Guard phase'))));
  original.action_step(80, '{"actions":{}}');
  restored.action_step(80, '{"actions":{}}');
  assert.deepEqual(
    JSON.parse(original.state_json()),
    JSON.parse(restored.state_json()),
    'Mid-enemy-turn save continuation differs',
  );
  const pointer = JSON.parse(
    original.map_input(JSON.stringify({ pointer_world: [-3.5, -2.5], mouse_buttons: [0] })),
  );
  assert.equal(pointer.actions.pointer_x, -3.5 / 16);
  assert.equal(pointer.actions.pointer_y, -2.5 / 16);
  assert.equal(pointer.actions.pointer_press, 1);
  const keyboard = JSON.parse(original.map_input(JSON.stringify({ keys: ['ArrowUp', 'Enter'] })));
  assert.equal(keyboard.actions.cursor_up, 1);
  assert.equal(keyboard.actions.confirm, 1);
} finally {
  original.free();
  restored.free();
}
console.log(
  JSON.stringify(
    {
      ok: true,
      project: 'Lumen Tactics',
      checks: [
        'all three missions won',
        'intentional loss and restart',
        'native/Wasm complete snapshots',
        'browser-normalized scene',
        'save JSON and continuation during motion and enemy AI',
        'pointer and keyboard device mappings',
      ],
      hashes,
    },
    null,
    2,
  ),
);
