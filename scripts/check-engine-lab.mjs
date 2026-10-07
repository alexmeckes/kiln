// Complete authored lab replay and save continuation through the selected game factory.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const project = resolve(root, 'examples/engine-lab');
const statusEnvelope = JSON.parse(
  execFileSync(resolve(root, 'target/debug/engine'), ['build-status', '--project', project]),
);
assert.equal(statusEnvelope.ok, true);
const status = statusEnvelope.result;
assert.equal(status.status, 'ready', 'Build Engine Lab before running conformance');
assert.equal(status.stale, false, 'Rebuild Engine Lab after source changes');
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(status.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
const reports = [];
for (const name of ['physics', 'animation', 'movement', 'characters']) {
  const requestPath = resolve(project, `tests/${name}.scenario.json`);
  const request = JSON.parse(readFileSync(requestPath, 'utf8'));
  const source = readFileSync(resolve(project, request.path), 'utf8');
  const native = JSON.parse(
    execFileSync(status.native, ['scenario', '--project', project, '--request', requestPath], {
      maxBuffer: 32 * 1024 * 1024,
    }),
  );
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.passed, true, JSON.stringify(native.result.assertions));
  const simulation = new WasmSimulation(source, request.seed);
  const restored = new WasmSimulation(source, 31);
  try {
    for (let tick = 0; tick < request.ticks; tick++) {
      simulation.action_step(1, JSON.stringify(request.actions?.[tick] || { actions: {} }));
    }
    const state = JSON.parse(simulation.state_json());
    assert.deepEqual(state, native.result.snapshot, `${name}: complete native/Wasm state differs`);
    restored.load_game(simulation.save_game(`${name} lab checkpoint`));
    for (let tick = 0; tick < 60; tick++) {
      const actions =
        name === 'characters'
          ? {
              'lab.target_x': -0.3,
              'lab.target_y': 0.2,
              'lab.target_z': 0.1,
              'lab.ik_bypass': tick < 15 ? 1 : 0,
            }
          : name === 'physics'
            ? { 'lab.move': 0.5, 'lab.lift': 0.8 }
            : name === 'movement'
              ? { 'lab.move': 0.5, 'lab.jump': tick < 15 ? 1 : 0 }
              : { 'lab.speed': 0.6, 'lab.upper': 0.7, 'lab.additive': 0.4 };
      const frame = JSON.stringify({ actions });
      simulation.action_step(1, frame);
      restored.action_step(1, frame);
      assert.deepEqual(
        JSON.parse(restored.state_json()),
        JSON.parse(simulation.state_json()),
        `${name}: restored continuation ${tick}`,
      );
    }
    const mapped = JSON.parse(
      simulation.map_input(
        JSON.stringify({
          keys:
            name === 'animation'
              ? ['KeyR', 'Space', 'KeyE']
              : ['ArrowRight', 'ArrowUp', 'KeyE', 'Space'],
        }),
      ),
    );
    assert.equal(
      mapped.actions[
        name === 'characters' ? 'lab.target_x' : name === 'animation' ? 'lab.speed' : 'lab.move'
      ],
      1,
    );
    assert.equal(
      mapped.actions[
        name === 'characters'
          ? 'lab.ik_bypass'
          : name === 'physics'
            ? 'lab.lift'
            : name === 'movement'
              ? 'lab.jump'
              : 'lab.upper'
      ],
      1,
    );
    if (name === 'animation') assert.equal(mapped.actions['lab.additive'], 1);
    if (name === 'characters') {
      assert.equal(mapped.actions['lab.target_y'], 1);
      assert.equal(mapped.actions['lab.target_z'], 1);
    }
    reports.push({
      name,
      tick: state.tick,
      state_hash: state.state_hash,
      restored_continuation_ticks: 60,
    });
  } finally {
    simulation.free();
    restored.free();
  }
}
console.log(
  JSON.stringify(
    { ok: true, build_id: status.build_id, profile: status.profile, reports },
    null,
    2,
  ),
);
