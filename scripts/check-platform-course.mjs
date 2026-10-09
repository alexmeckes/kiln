// Engine Lab: native/Wasm replay, active-drop restore and real logical mappings.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const project = resolve(root, 'examples/engine-lab');
const output = resolve(
  process.argv[2] ||
    `test-results/platforms2d/lab-${new Date().toISOString().replaceAll(':', '-')}`,
);
mkdirSync(dirname(output), { recursive: true });
mkdirSync(output);
const save = (name, value) =>
  writeFileSync(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
const report = { ok: false, evidence: output, reports: [] };
const rider = '8a000000-0000-4000-8000-000000000002';
const motor = (snapshot) => snapshot.scene.entities[rider].components['engine.character_motor2d@1'];

try {
  const envelope = JSON.parse(
    execFileSync(resolve(root, 'target/debug/engine'), ['build-status', '--project', project]),
  );
  save('build-status.json', envelope);
  assert.equal(envelope.ok, true);
  const status = envelope.result;
  assert.equal(status.status, 'ready', 'Build Engine Lab before running conformance');
  assert.equal(status.stale, false, 'Rebuild Engine Lab after source changes');
  report.build_id = status.build_id;
  report.profile = status.profile;
  const { initSync, WasmSimulation } = await import(
    pathToFileURL(resolve(status.web, 'pkg/engine_web.js'))
  );
  initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
  for (const name of ['platform-carry', 'platform-drop']) {
    const requestPath = resolve(project, `tests/${name}.scenario.json`);
    const request = JSON.parse(readFileSync(requestPath, 'utf8'));
    const source = readFileSync(resolve(project, request.path), 'utf8');
    save(`${name}.request.json`, request);
    writeFileSync(resolve(output, `${name}.scene.json`), source);
    const raw = execFileSync(
      status.native,
      ['scenario', '--project', project, '--request', requestPath],
      { maxBuffer: 32 * 1024 * 1024, encoding: 'utf8' },
    );
    writeFileSync(resolve(output, `${name}.native.json`), raw);
    const native = JSON.parse(raw);
    assert.equal(native.ok, true, JSON.stringify(native));
    assert.equal(native.result.passed, true, JSON.stringify(native.result.assertions));
    const simulation = new WasmSimulation(source, request.seed);
    const restored = new WasmSimulation(source, 31);
    let activeDropRestored = false;
    let restoredTicks = 0;
    try {
      for (let tick = 0; tick < request.ticks; tick++) {
        const frame = JSON.stringify(request.actions?.[tick] || { actions: {} });
        simulation.action_step(1, frame);
        if (activeDropRestored) {
          restored.action_step(1, frame);
          assert.deepEqual(
            JSON.parse(restored.state_json()),
            JSON.parse(simulation.state_json()),
            `${name}: active-drop continuation ${tick}`,
          );
          assert.deepEqual(
            JSON.parse(restored.checkpoint_json()),
            JSON.parse(simulation.checkpoint_json()),
            `${name}: active-drop solver continuation ${tick}`,
          );
          restoredTicks++;
        }
        if (name === 'platform-drop' && tick === 60) {
          const snapshot = JSON.parse(simulation.state_json());
          save('active-drop.wasm.json', snapshot);
          assert.equal(motor(snapshot).ignored_platform, '8a000000-0000-4000-8000-000000000010');
          assert.equal(motor(snapshot).drop_through, false, 'Drop request must be consumed');
          restored.load_game(simulation.save_game('Active platform drop'));
          assert.deepEqual(
            JSON.parse(restored.state_json()),
            snapshot,
            'Restore keeps active drop',
          );
          const checkpoint = JSON.parse(simulation.checkpoint_json());
          save('active-drop.checkpoint.json', checkpoint);
          assert.deepEqual(
            JSON.parse(restored.checkpoint_json()),
            checkpoint,
            'Restore keeps solver',
          );
          activeDropRestored = true;
        }
      }
      const snapshot = JSON.parse(simulation.state_json());
      save(`${name}.wasm.json`, snapshot);
      assert.deepEqual(snapshot, native.result.snapshot, `${name}: native/Wasm state differs`);
      restored.load_game(simulation.save_game('Platform endpoint'));
      assert.deepEqual(
        JSON.parse(restored.state_json()),
        snapshot,
        `${name}: endpoint restoration`,
      );
      const checkpoint = JSON.parse(simulation.checkpoint_json());
      save(`${name}.endpoint-checkpoint.json`, checkpoint);
      assert.deepEqual(
        JSON.parse(restored.checkpoint_json()),
        checkpoint,
        `${name}: restored solver`,
      );
      for (let tick = 0; tick < 120; tick++) {
        const frame = JSON.stringify({
          actions: {
            'lab.platform_move': tick < 60 ? 0.7 : -0.4,
            'lab.platform_jump': tick === 0 || tick === 60 ? 1 : 0,
            'lab.platform_drop': tick === 50 ? 1 : 0,
            'lab.platform_restart': tick === 100 ? 1 : 0,
          },
        });
        simulation.action_step(1, frame);
        restored.action_step(1, frame);
        assert.deepEqual(
          JSON.parse(restored.state_json()),
          JSON.parse(simulation.state_json()),
          `${name}: restored endpoint continuation ${tick}`,
        );
        assert.deepEqual(
          JSON.parse(restored.checkpoint_json()),
          JSON.parse(simulation.checkpoint_json()),
          `${name}: restored endpoint solver continuation ${tick}`,
        );
        restoredTicks++;
      }
      const mapped = JSON.parse(
        simulation.map_input(
          JSON.stringify({ keys: ['ArrowRight', 'Space', 'ArrowDown', 'KeyR'] }),
        ),
      );
      for (const action of ['move', 'jump', 'drop', 'restart']) {
        assert.equal(mapped.actions[`lab.platform_${action}`], 1, `${name}: ${action} mapping`);
      }
      save(`${name}.terminal-checkpoint.json`, JSON.parse(simulation.checkpoint_json()));
      save(`${name}.restored-terminal-checkpoint.json`, JSON.parse(restored.checkpoint_json()));
      report.reports.push({
        name,
        tick: snapshot.tick,
        assertions: native.result.assertions.length,
        state_hash: snapshot.state_hash,
        complete_native_wasm_equality: true,
        complete_restored_checkpoint_equality: true,
        active_drop_restored: activeDropRestored,
        restored_continuation_ticks: restoredTicks,
        keyboard_actions: 4,
      });
    } finally {
      simulation.free();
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
