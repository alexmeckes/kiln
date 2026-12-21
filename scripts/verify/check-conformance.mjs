// Compare real native execution with the compiled Wasm module, without a GPU.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { initSync, WasmSimulation } from '../../web/pkg/engine_web.js';

const root = fileURLToPath(new URL('../../', import.meta.url));
const executable = resolve(root, 'target/debug/engine');
initSync({ module: readFileSync(resolve(root, 'web/pkg/engine_web_bg.wasm')) });
const temp = mkdtempSync(join(tmpdir(), 'engine-conformance-'));
const source = JSON.parse(readFileSync(resolve(root, 'examples/arena.scene.json'), 'utf8'));
// Keep gameplay active throughout the long test, including enemy motion.
for (const [id, entity] of Object.entries(source.entities)) {
  if (entity.components['game.pickup@1']) delete source.entities[id];
  if (entity.components['game.player@1']) entity.components['game.player@1'].health = 10000;
}
const sceneJSON = JSON.stringify(source);
const scene = join(temp, 'scene.json');
const inputsPath = join(temp, 'inputs.json');
writeFileSync(scene, sceneJSON);
const input = (tick) => ({
  move_x: tick % 240 < 120 ? 1 : -1,
  move_z: tick % 360 < 180 ? 0.5 : -0.5,
  dash: tick % 301 === 0,
});
const inputs = Array.from({ length: 10000 }, (_, tick) => input(tick));
const runNative = (ticks) => {
  writeFileSync(inputsPath, JSON.stringify(inputs.slice(0, ticks)));
  const envelope = JSON.parse(
    execFileSync(
      executable,
      ['simulate', scene, '--ticks', String(ticks), '--seed', '17', '--inputs', inputsPath],
      { maxBuffer: 8 * 1024 * 1024 },
    ),
  );
  assert.equal(envelope.ok, true);
  return envelope.result;
};
try {
  const simulation = new WasmSimulation(sceneJSON, 17);
  let previous = 0;
  let checkpoint;
  const hashes = [];
  for (const ticks of [0, 1, 12, 300, 601, 2000, 10000]) {
    for (let tick = previous; tick < ticks; tick++)
      simulation.step(1, JSON.stringify(inputs[tick]));
    const actual = JSON.parse(simulation.snapshot_json());
    const native = runNative(ticks);
    assert.deepEqual(actual, native.snapshot, `Native/Wasm state differs at tick ${ticks}`);
    hashes.push({ tick: ticks, state_hash: actual.state_hash });
    if (ticks === 2000) checkpoint = JSON.stringify(native.checkpoint);
    previous = ticks;
  }
  const restored = new WasmSimulation(sceneJSON, 999);
  restored.restore_checkpoint(checkpoint);
  for (let tick = 2000; tick < 10000; tick++) restored.step(1, JSON.stringify(inputs[tick]));
  assert.equal(
    restored.snapshot_json(),
    simulation.snapshot_json(),
    'Native checkpoint did not restore and continue identically in Wasm',
  );
  const before = simulation.snapshot_json();
  assert.throws(() => simulation.step(1, '{"move_x":2}'));
  assert.throws(() => simulation.load_scene('{}'));
  const corrupt = JSON.parse(simulation.checkpoint_json());
  corrupt.resources['game.arena.state@1'].score++;
  assert.throws(() => simulation.restore_checkpoint(JSON.stringify(corrupt)));
  assert.equal(simulation.snapshot_json(), before, 'Rejected operations changed the world');
  simulation.free();
  restored.free();
  console.log(
    JSON.stringify(
      {
        ok: true,
        checks: [
          'native/Wasm snapshots',
          'native checkpoint into Wasm',
          'invalid input, scene, checkpoint preserve state',
        ],
        hashes,
      },
      null,
      2,
    ),
  );
} finally {
  rmSync(temp, { recursive: true, force: true });
}
