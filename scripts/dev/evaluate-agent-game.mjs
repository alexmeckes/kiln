// Coordinator-owned held-out behavioral evaluation. The agent receives the brief,
// not this implementation. Uses public native/Wasm interfaces exclusively.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { resolve, dirname } from 'node:path';
import { pathToFileURL } from 'node:url';

const project = resolve(process.argv[2]);
const output = resolve(process.argv[3] || 'test-results/agent-evaluation/result.json');
const status = JSON.parse(readFileSync(resolve(project, '.engine/build-status.json')));
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(status.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
const source = JSON.stringify(JSON.parse(readFileSync(resolve(project, 'scenes/main.scene.json'))));
const player = '40000000-0000-4000-8000-000000000001';
const checks = [];
const failures = [];
const stateOf = (sim) => JSON.parse(sim.state_json());
const position = (state) =>
  state.scene.entities[player].components['engine.transform3d@1'].translation;
const stateResource = (state) => state.resources['collector.state@1'];

async function check(name, run) {
  try {
    await run();
    checks.push(name);
  } catch (error) {
    failures.push({ name, message: String(error.stack || error) });
  }
}
function step(sim, actions, ticks = 1) {
  sim.action_step(ticks, JSON.stringify({ actions }));
}
function closeTo(actual, expected, tolerance = 0.015) {
  assert.ok(Math.abs(actual - expected) < tolerance, `${actual} != ${expected}`);
}
await check('idle and cardinal speed', () => {
  const sim = new WasmSimulation(source, 37);
  try {
    step(sim, {}, 10);
    assert.deepEqual(stateResource(stateOf(sim)), {
      ...stateResource(stateOf(sim)),
      score: 0,
      won: false,
    });
    closeTo(position(stateOf(sim))[0], 0);
    step(sim, { move_x: -1 }, 60);
    closeTo(position(stateOf(sim))[0], -3);
    closeTo(position(stateOf(sim))[2], 0);
  } finally {
    sim.free();
  }
});
await check('normalized diagonal movement', () => {
  const sim = new WasmSimulation(source, 37);
  try {
    step(sim, { move_x: -1, move_z: 1 }, 60);
    const [x, , z] = position(stateOf(sim));
    closeTo(Math.hypot(x, z), 3);
    closeTo(x, -3 / Math.sqrt(2));
  } finally {
    sim.free();
  }
});
await check(
  'held-out route, no double collection, win, restart edge and exact continuation',
  () => {
    const original = new WasmSimulation(source, 37);
    const restored = new WasmSimulation(source, 91);
    const tape = [];
    const advance = (actions, ticks) => {
      for (let n = 0; n < ticks; n++) {
        step(original, actions);
        tape.push({ actions });
      }
    };
    try {
      // Visit the western beacon first, opposite to the order listed in the brief.
      advance({ move_x: -1 }, 40);
      advance({ move_z: -1 }, 40);
      assert.equal(stateResource(stateOf(original)).score, 1);
      advance({}, 25);
      assert.equal(stateResource(stateOf(original)).score, 1);
      advance({ move_x: 1 }, 80);
      assert.equal(stateResource(stateOf(original)).score, 2);
      restored.load_game(JSON.stringify(JSON.parse(original.save_game('Mid-route'))));
      for (let n = 0; n < 40; n++) {
        step(restored, { move_z: 1 });
        advance({ move_z: 1 }, 1);
      }
      assert.deepEqual(stateOf(restored), stateOf(original));
      assert.equal(stateResource(stateOf(original)).score, 3);
      assert.equal(stateResource(stateOf(original)).won, true);
      const request = {
        path: 'scenes/main.scene.json',
        ticks: tape.length,
        seed: 37,
        actions: tape,
        assertions: [
          { path: '/resources/collector.state@1/score', op: 'eq', value: 3 },
          { path: '/resources/collector.state@1/won', op: 'eq', value: true },
        ],
      };
      const response = JSON.parse(
        execFileSync(
          status.native,
          ['project-operation', '--project', project, '--operation', 'scenario'],
          { input: JSON.stringify(request), maxBuffer: 32 * 1024 * 1024 },
        ),
      );
      assert.equal(response.ok, true);
      assert.equal(response.result.passed, true);
      assert.deepEqual(response.result.snapshot, stateOf(original));
      step(original, { restart: 1 });
      assert.equal(stateResource(stateOf(original)).score, 0);
      assert.equal(stateResource(stateOf(original)).won, false);
      closeTo(position(stateOf(original))[0], 0);
      closeTo(position(stateOf(original))[2], 0);
      step(original, { restart: 1, move_x: -1 }, 20);
      assert.ok(position(stateOf(original))[0] < -0.8, 'Held restart reset repeatedly');
      step(original, {});
      step(original, { restart: 1 });
      step(original, { move_x: 1 }, 40);
      assert.equal(stateResource(stateOf(original)).score, 1);
    } finally {
      original.free();
      restored.free();
    }
  },
);
await check('discovered contracts, visible HUD and authored keyboard controls', () => {
  const schema = JSON.parse(
    execFileSync(status.native, ['schema'], { maxBuffer: 16 * 1024 * 1024 }),
  );
  assert.equal(schema.ok, true);
  const sim = new WasmSimulation(source, 37);
  try {
    const entities = Object.values(stateOf(sim).scene.entities);
    assert.ok(
      entities.some((e) => e.components['engine.ui@1']?.binding?.resource === 'collector.state@1'),
    );
    assert.ok(
      entities.some((e) =>
        e.components['engine.input_map@1']?.bindings?.some(
          (b) => b.kind === 'keyboard' && b.action === 'move_x',
        ),
      ),
    );
    assert.ok(entities.some((e) => e.components['engine.follow_camera@1']));
    assert.ok(JSON.stringify(schema.result).includes('collector.state@1'));
  } finally {
    sim.free();
  }
});
mkdirSync(dirname(output), { recursive: true });
const report = {
  passed: failures.length === 0,
  project,
  build_id: status.build_id,
  source_hash: status.source_hash,
  checks,
  failures,
  scope:
    'Single prespecified creation task; complete native/Wasm state, save, action and HUD contracts. Public-write compliance and actual browser play require separate audit.',
};
writeFileSync(output, JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
process.exitCode = failures.length ? 1 : 0;
