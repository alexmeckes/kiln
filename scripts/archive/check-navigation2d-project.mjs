// Invoked by check-navigation2d-project.py with its freshly compiled application.
// Orchestrates Rust/Wasm APIs only; no simulation or routing logic lives here.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const config = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const save = (name, value) =>
  writeFileSync(resolve(config.output, name), JSON.stringify(value, null, 2) + '\n');
const report = { passed: false, native_comparisons: [], exact_continuation_ticks: 0 };
let uninterrupted;
let restored;

function snapshot(simulation) {
  return JSON.parse(simulation.state_json());
}

function checkpoint(simulation) {
  return JSON.parse(simulation.checkpoint_json());
}

function assertConsumedIntent(state) {
  const components = state.scene.entities[config.actor].components;
  const motor = components['engine.top_down_motor2d@1'];
  const navigation = components['engine.navigation_agent_state2d@1'];
  assert.deepEqual(motor.desired_velocity, [0, 0]);
  assert.equal(motor.intent_mode, 'held');
  assert.equal(motor.receipt.intent_mode, 'once');
  assert.deepEqual(navigation.last_motion, motor.receipt);
  assert.equal(navigation.request.kind, 'move_to');
  assert.equal(navigation.request.revision, 1);
  assert.equal(navigation.request.sampled_revision, 1);
}

try {
  const { initSync, WasmSimulation } = await import(
    pathToFileURL(resolve(config.web, 'pkg/engine_web.js'))
  );
  initSync({ module: readFileSync(resolve(config.web, 'pkg/engine_web_bg.wasm')) });
  const source = readFileSync(config.scene, 'utf8');
  const native = new Map(
    config.trials.map((trial) => [
      trial.ticks,
      { ...trial, result: JSON.parse(readFileSync(trial.native, 'utf8')) },
    ]),
  );
  uninterrupted = new WasmSimulation(source, config.seed);
  const input = JSON.stringify({ actions: {} });
  for (let tick = 1; tick <= config.ticks; tick++) {
    uninterrupted.action_step(1, input);
    if (restored) {
      restored.action_step(1, input);
      assert.deepEqual(
        snapshot(restored),
        snapshot(uninterrupted),
        `Restored state at tick ${tick}`,
      );
      assert.deepEqual(
        checkpoint(restored),
        checkpoint(uninterrupted),
        `Restored complete checkpoint at tick ${tick}`,
      );
      report.exact_continuation_ticks++;
    }
    const comparison = native.get(tick);
    if (comparison) {
      const state = snapshot(uninterrupted);
      assertConsumedIntent(state);
      assert.equal(comparison.result.passed, true);
      assert.deepEqual(state, comparison.result.snapshot, `${comparison.name}: native/Wasm state`);
      save(`${comparison.name}.wasm.json`, state);
      report.native_comparisons.push({
        name: comparison.name,
        tick,
        state_hash: state.state_hash,
        exact_complete_snapshot: true,
      });
    }
    if (tick === config.restore_tick) {
      const state = snapshot(uninterrupted);
      assert.equal(
        state.scene.entities[config.actor].components['engine.navigation_agent_state2d@1'].status,
        'following',
        'Save must retain an active route, not an already-finished actor',
      );
      const savedCheckpoint = checkpoint(uninterrupted);
      const saved = uninterrupted.save_game('Independent Navigation2D route continuation');
      save('active.save.json', JSON.parse(saved));
      save('active.checkpoint.json', savedCheckpoint);
      restored = uninterrupted.saved_candidate(saved);
      assert.deepEqual(snapshot(restored), state);
      assert.deepEqual(checkpoint(restored), savedCheckpoint);
      assert.deepEqual(
        snapshot(uninterrupted),
        state,
        'Candidate admission mutated the live owner',
      );
      assert.deepEqual(checkpoint(uninterrupted), savedCheckpoint);
      const corrupt = JSON.parse(saved);
      corrupt.checksum = '0'.repeat(64);
      assert.throws(() => uninterrupted.saved_candidate(JSON.stringify(corrupt)));
      assert.deepEqual(snapshot(uninterrupted), state, 'Rejected save mutated the live owner');
      assert.deepEqual(checkpoint(uninterrupted), savedCheckpoint);
      report.corrupt_save_rejected_without_mutation = true;
    }
  }
  assert.ok(restored, 'The configured save point must be exercised');
  assert.equal(report.native_comparisons.length, config.trials.length);
  assert.equal(report.exact_continuation_ticks, config.ticks - config.restore_tick);
  save('continued.checkpoint.json', checkpoint(uninterrupted));
  save('restored-continued.checkpoint.json', checkpoint(restored));
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  process.exitCode = 1;
  console.error(report.error);
} finally {
  restored?.free();
  uninterrupted?.free();
  save('wasm-report.json', report);
  console.log(JSON.stringify(report, null, 2));
}
