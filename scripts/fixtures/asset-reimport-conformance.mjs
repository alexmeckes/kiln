// Exact simulation evidence for a scratch project created by check-asset-reimport.py.
// This does not instantiate a renderer or establish browser/device behavior.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const config = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const scenario = JSON.parse(readFileSync(config.scenario, 'utf8'));
const native = JSON.parse(readFileSync(config.native, 'utf8'));
const source = readFileSync(config.source, 'utf8');
const save = (name, value) =>
  writeFileSync(resolve(config.output, name), JSON.stringify(value, null, 2) + '\n');
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(config.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(resolve(config.web, 'pkg/engine_web_bg.wasm')) });
const simulation = new WasmSimulation(source, scenario.seed);
const owners = [simulation];
const report = {
  format: 'asset-reimport-conformance-v1',
  passed: false,
  mode: scenario.mode || 'scene',
  ticks: scenario.ticks,
  scope:
    'Complete native/Wasm campaign endpoint and exact Wasm save continuation; no fields removed or numeric tolerances',
  save_continuation_ticks: 0,
};

function step(owner, frame) {
  owner.action_step(1, JSON.stringify(frame));
  if (scenario.mode === 'session') {
    const status = JSON.parse(owner.session_status_json());
    assert.notEqual(status.phase, 'failed', JSON.stringify(status));
    if (status.phase === 'prepared') {
      owner.activate_prepared(owner.take_prepared(status.epoch));
    }
  }
}

try {
  assert.equal(native.passed, true);
  for (let tick = 0; tick < scenario.ticks; tick++) {
    step(simulation, scenario.actions[tick] || { actions: {} });
  }
  const snapshot = JSON.parse(simulation.state_json());
  save('campaign.wasm-snapshot.json', snapshot);
  assert.deepEqual(snapshot, native.snapshot, 'Complete native/Wasm campaign state differs');
  const saved = simulation.save_game('Reimported campaign endpoint');
  writeFileSync(resolve(config.output, 'campaign.save.json'), saved);
  const restored = simulation.saved_candidate(saved);
  owners.push(restored);
  assert.deepEqual(JSON.parse(restored.state_json()), snapshot);
  assert.deepEqual(
    JSON.parse(restored.checkpoint_json()),
    JSON.parse(simulation.checkpoint_json()),
  );
  for (let tick = 0; tick < 12; tick++) {
    step(simulation, { actions: {} });
    step(restored, { actions: {} });
    assert.deepEqual(JSON.parse(restored.state_json()), JSON.parse(simulation.state_json()));
    assert.deepEqual(
      JSON.parse(restored.checkpoint_json()),
      JSON.parse(simulation.checkpoint_json()),
    );
    report.save_continuation_ticks++;
  }
  report.passed = true;
} catch (error) {
  report.error = String(error).slice(0, 6000);
  process.exitCode = 1;
} finally {
  for (const owner of owners) owner.free();
  save('conformance-report.json', report);
}
console.log(JSON.stringify(report, null, 2));
