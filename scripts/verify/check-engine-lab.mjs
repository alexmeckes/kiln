// Complete authored lab replay and save continuation through the selected game factory.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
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
// Each workload declares physical mappings and continuation intent together.
const workloads = {
  physics: {
    continuation: () => ({ 'lab.move': 0.5, 'lab.lift': 0.8 }),
    keys: ['ArrowRight', 'Space'],
    expected: { 'lab.move': 1, 'lab.lift': 1 },
  },
  animation: {
    continuation: () => ({ 'lab.speed': 0.6, 'lab.upper': 0.7, 'lab.additive': 0.4 }),
    keys: ['KeyR', 'Space', 'KeyE'],
    expected: { 'lab.speed': 1, 'lab.upper': 1, 'lab.additive': 1 },
  },
  movement: {
    continuation: (tick) => ({ 'lab.move': 0.5, 'lab.jump': tick < 15 ? 1 : 0 }),
    keys: ['ArrowRight', 'Space'],
    expected: { 'lab.move': 1, 'lab.jump': 1 },
  },
  characters: {
    continuation: (tick) => ({
      'lab.target_x': -0.3,
      'lab.target_y': 0.2,
      'lab.target_z': 0.1,
      'lab.ik_bypass': tick < 15 ? 1 : 0,
    }),
    keys: ['ArrowRight', 'ArrowUp', 'KeyE', 'Space'],
    expected: { 'lab.target_x': 1, 'lab.target_y': 1, 'lab.target_z': 1, 'lab.ik_bypass': 1 },
  },
  locomotion: {
    continuation: (tick) => ({
      'lab.strafe': tick < 30 ? -0.4 : 0.25,
      'lab.forward': 0.65,
      'lab.turn': -0.5,
    }),
    keys: ['KeyW', 'KeyD', 'KeyQ'],
    expected: { 'lab.forward': 1, 'lab.strafe': 1, 'lab.turn': 1 },
  },
};
for (const phase of ['wall', 'slide', 'stairs', 'course']) {
  workloads[`collision-${phase}`] = {
    continuation: (tick) => ({
      'lab.strafe': -0.4,
      'lab.forward': 0.7,
      'lab.turn': 0.2,
      'lab.jump': tick === 0 ? 1 : 0,
    }),
    keys: ['KeyW', 'KeyD', 'KeyQ', 'Space'],
    expected: { 'lab.forward': 1, 'lab.strafe': 1, 'lab.turn': 1, 'lab.jump': 1 },
  };
}
const reports = [];
for (const [name, workload] of Object.entries(workloads)) {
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
      const frame = JSON.stringify({ actions: workload.continuation(tick) });
      simulation.action_step(1, frame);
      restored.action_step(1, frame);
      assert.deepEqual(
        JSON.parse(restored.state_json()),
        JSON.parse(simulation.state_json()),
        `${name}: restored continuation ${tick}`,
      );
    }
    const mapped = JSON.parse(simulation.map_input(JSON.stringify({ keys: workload.keys })));
    for (const [action, value] of Object.entries(workload.expected)) {
      assert.equal(mapped.actions[action], value, `${name}: physical mapping ${action}`);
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
