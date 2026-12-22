// Complete state comparison uses the same authored scene and input tapes in both runtimes.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const project = fileURLToPath(new URL('../', import.meta.url));
const status = JSON.parse(readFileSync(resolve(project, '.engine/build-status.json'), 'utf8'));
assert.equal(status.status, 'ready', 'Build Signal Run before running conformance');
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(status.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
const parsedScene = JSON.parse(readFileSync(resolve(project, 'scenes/main.scene.json'), 'utf8'));
for (const entity of Object.values(parsedScene.entities || {})) {
  const rig = entity?.components?.['engine.rig@1'];
  if (rig && rig.clips == null && typeof rig.clips_asset === 'string') {
    const bytes = readFileSync(resolve(project, 'assets', `${rig.clips_asset}.rig`));
    assert.equal(createHash('sha256').update(bytes).digest('hex'), rig.clips_asset);
    const asset = JSON.parse(bytes.toString('utf8'));
    assert.equal(asset.format, 'engine-rig-clips');
    assert.equal(asset.version, 1);
    rig.clips = asset.clips;
  }
}
const source = JSON.stringify(parsedScene);
const hashes = [];
for (const name of ['traversal', 'combat', 'mission', 'defeat', 'restart']) {
  const requestPath = resolve(project, `tests/${name}.scenario.json`);
  const request = JSON.parse(readFileSync(requestPath, 'utf8'));
  const native = JSON.parse(
    execFileSync(status.native, ['scenario', '--project', project, '--request', requestPath], {
      maxBuffer: 32 * 1024 * 1024,
    }),
  );
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.passed, true, JSON.stringify(native.result.assertions));
  const sim = new WasmSimulation(source, request.seed);
  try {
    for (let tick = 0; tick < request.ticks; tick++) {
      sim.action_step(1, JSON.stringify(request.actions[tick] || { actions: {} }));
    }
    const state = JSON.parse(sim.state_json());
    assert.deepEqual(state, native.result.snapshot, `${name}: complete native/Wasm state differs`);
    hashes.push({ name, tick: state.tick, state_hash: state.state_hash });
  } finally {
    sim.free();
  }
}
const original = new WasmSimulation(source, 17);
const restored = new WasmSimulation(source, 31);
try {
  original.action_step(5, '{"actions":{}}');
  original.action_step(1, '{"actions":{"jump":1,"move_z":-1}}');
  original.action_step(2, '{"actions":{"move_z":-1}}');
  restored.load_game(JSON.stringify(JSON.parse(original.save_game('Jump and crossfade'))));
  for (let tick = 0; tick < 80; tick++) {
    const actions = JSON.stringify({ actions: { move_z: -0.5, orbit: tick < 30 ? 0.3 : 0 } });
    original.action_step(1, actions);
    restored.action_step(1, actions);
    assert.deepEqual(
      JSON.parse(original.state_json()),
      JSON.parse(restored.state_json()),
      `Save continuation at tick ${tick}`,
    );
  }
  const keyboard = JSON.parse(
    original.map_input(JSON.stringify({ keys: ['KeyW', 'Space', 'KeyC'] })),
  );
  assert.equal(keyboard.actions.move_z, -1);
  assert.equal(keyboard.actions.jump, 1);
  assert.equal(keyboard.actions.interact, 1);
} finally {
  original.free();
  restored.free();
}
console.log(
  JSON.stringify(
    {
      ok: true,
      project: 'Signal Run',
      checks: [
        'input-only mission completion with ramp and gap',
        'combat, loss and restart',
        'complete native/Wasm snapshots',
        'mid-jump and crossfade save continuation',
        'keyboard mappings',
      ],
      hashes,
    },
    null,
    2,
  ),
);
