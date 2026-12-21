// Current compiled Lab: complete native/Wasm replay and live projectile saves.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const project = resolve(root, 'examples/engine-lab');
const output = resolve(process.argv[2] || `test-results/mechanics2d/${Date.now()}`);
mkdirSync(dirname(output), { recursive: true });
mkdirSync(output);
const save = (name, value) =>
  writeFileSync(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
const report = { ok: false, evidence: output, trials: [] };
try {
  const statusReply = JSON.parse(
    execFileSync(resolve(root, 'target/debug/engine'), ['build-status', '--project', project]),
  );
  save('build-status.json', statusReply);
  assert.equal(statusReply.ok, true);
  const status = statusReply.result;
  assert.equal(status.status, 'ready');
  assert.equal(status.stale, false, 'Build the current Engine Lab first');
  report.build_id = status.build_id;
  const { initSync, WasmSimulation } = await import(
    pathToFileURL(resolve(status.web, 'pkg/engine_web.js'))
  );
  initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
  const course = JSON.parse(
    readFileSync(resolve(project, 'tests/mechanics.scenario.json'), 'utf8'),
  );
  const trials = [
    { name: 'mechanisms-and-hits', request: course, restoreAt: 40 },
    {
      name: 'projectile-in-flight',
      restoreAt: 2,
      request: {
        path: course.path,
        seed: 31,
        ticks: 80,
        actions: [{ actions: { 'lab.platform_move': -1, 'lab.mechanics_fire': 1 } }],
        assertions: [{ path: '/resources/lab.mechanics_course@1/shots', op: 'eq', value: 1 }],
      },
    },
  ];
  for (const trial of trials) {
    const source = readFileSync(resolve(project, trial.request.path), 'utf8');
    const requestPath = resolve(output, `${trial.name}.request.json`);
    save(`${trial.name}.request.json`, trial.request);
    const native = JSON.parse(
      execFileSync(status.native, ['scenario', '--project', project, '--request', requestPath], {
        maxBuffer: 32 * 1024 * 1024,
      }),
    );
    save(`${trial.name}.native.json`, native);
    assert.equal(native.ok, true, JSON.stringify(native));
    assert.equal(native.result.passed, true, JSON.stringify(native.result.assertions));
    const run = new WasmSimulation(source, trial.request.seed);
    const restored = new WasmSimulation(source, 99);
    let restoring = false;
    let restoredTicks = 0;
    try {
      for (let tick = 0; tick < trial.request.ticks; tick++) {
        const input = JSON.stringify(trial.request.actions[tick] || { actions: {} });
        run.action_step(1, input);
        if (restoring) {
          restored.action_step(1, input);
          assert.deepEqual(JSON.parse(restored.state_json()), JSON.parse(run.state_json()));
          assert.deepEqual(
            JSON.parse(restored.checkpoint_json()),
            JSON.parse(run.checkpoint_json()),
          );
          restoredTicks++;
        }
        if (tick === trial.restoreAt) {
          const snapshot = JSON.parse(run.state_json());
          if (trial.name === 'projectile-in-flight') {
            assert.ok(
              snapshot.resources['lab.mechanics_course@1'].bolt_ticks > 0,
              'Save must contain an active projectile',
            );
          }
          save(`${trial.name}.active.json`, snapshot);
          save(`${trial.name}.checkpoint.json`, JSON.parse(run.checkpoint_json()));
          restored.load_game(run.save_game('Mechanisms active continuation'));
          assert.deepEqual(JSON.parse(restored.state_json()), snapshot);
          assert.deepEqual(
            JSON.parse(restored.checkpoint_json()),
            JSON.parse(run.checkpoint_json()),
          );
          restoring = true;
        }
      }
      const snapshot = JSON.parse(run.state_json());
      save(`${trial.name}.wasm.json`, snapshot);
      assert.deepEqual(
        snapshot,
        native.result.snapshot,
        `${trial.name}: complete native/Wasm equality`,
      );
      const mapped = JSON.parse(
        run.map_input(
          JSON.stringify({ keys: ['ArrowRight', 'Space', 'ArrowDown', 'KeyR', 'KeyE', 'KeyF'] }),
        ),
      );
      for (const action of [
        'lab.platform_move',
        'lab.platform_jump',
        'lab.platform_drop',
        'lab.platform_restart',
        'lab.mechanics_fire',
        'lab.mechanics_melee',
      ]) {
        assert.equal(mapped.actions[action], 1, action);
      }
      report.trials.push({
        name: trial.name,
        assertions: native.result.assertions.length,
        state_hash: snapshot.state_hash,
        exact_native_wasm_state: true,
        exact_checkpoint_continuation_ticks: restoredTicks,
        keyboard_actions: 6,
      });
    } finally {
      run.free();
      restored.free();
    }
  }
  report.ok = true;
} catch (error) {
  report.error = String(error.stack || error);
  process.exitCode = 1;
} finally {
  save('report.json', report);
  console.log(JSON.stringify(report, null, 2));
}
