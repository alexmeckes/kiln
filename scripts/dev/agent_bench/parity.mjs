// Optional second opinion on recorded native probes. No renderer, server or agent.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { expandScenarioInputs, scenarioInputAt } from '../scenario-inputs.mjs';

const [study, pkg] = process.argv.slice(2).map((arg) => resolve(arg));
const read = (file) => readFileSync(file, 'utf8');
const results = JSON.parse(read(join(study, 'results.json')));
const { initSync, WasmSimulation } = await import(pathToFileURL(join(pkg, 'engine_web.js')));
const wasm = readFileSync(join(pkg, 'engine_web_bg.wasm'));
initSync({ module: wasm });

function replay(scene, { request, hash }) {
  const sim = new WasmSimulation(scene, request.seed);
  const tape = expandScenarioInputs(request);
  let restored;
  try {
    for (let i = 0; i < request.ticks; i++) {
      if (i === request.checkpoint_at) {
        restored = WasmSimulation.from_checkpoint(scene, sim.checkpoint_json());
        assert.equal(restored.state_hash(), sim.state_hash());
      }
      const frame = JSON.stringify(scenarioInputAt(sim, tape, i));
      sim.action_step(1, frame);
      restored?.action_step(1, frame);
    }
    assert.equal(sim.state_hash(), hash);
    if (restored) assert.equal(restored.state_hash(), hash);
    return { inputs: request.ticks, restored: Boolean(restored), hash };
  } finally {
    restored?.free();
    sim.free();
  }
}

const checks = [];
for (const [id, result] of Object.entries(results)) {
  for (const probe of result.replays ?? []) {
    const scene = read(join(study, id, 'submission/scenes/main.scene.json'));
    try {
      checks.push({ id, label: probe.label, ...replay(scene, probe), passed: true });
    } catch (error) {
      checks.push({ id, label: probe.label, passed: false, error: String(error) });
    }
  }
}
const output = {
  wasm_sha256: createHash('sha256').update(wasm).digest('hex'),
  passed: checks.length > 0 && checks.every((c) => c.passed),
  checks,
};
writeFileSync(join(study, 'parity.json'), JSON.stringify(output, null, 2) + '\n');
console.log(checks.length, 'replays,', checks.filter((c) => !c.passed).length, 'mismatches');
if (!output.passed) process.exitCode = 1;
