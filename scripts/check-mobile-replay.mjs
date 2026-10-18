// Replay actual Android device input through the matching bundled Wasm runtime.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { pathToFileURL } from 'node:url';
const [outputArg, pkgArg] = process.argv.slice(2);
const output = resolve(outputArg);
const pkg = resolve(pkgArg);
const bindings = await import(pathToFileURL(join(pkg, 'engine_web.js')));
bindings.initSync({ module: readFileSync(join(pkg, 'engine_web_bg.wasm')) });
const scene = readFileSync(join(output, 'export/resources/player/scene.json'), 'utf8');
const reports = [];
for (const name of ['background', 'resumed', 'relaunched']) {
  const report = JSON.parse(readFileSync(join(output, `${name}.json`)));
  assert.equal(report.error, null);
  assert.equal(report.trace_truncated, false, 'Complete device trace is required');
  const simulation = bindings.WasmSimulation.from_checkpoint(
    scene,
    JSON.stringify(report.initial_checkpoint),
  );
  try {
    for (const input of report.input_frames) simulation.action_step(1, JSON.stringify(input));
    assert.deepEqual(JSON.parse(simulation.checkpoint_json()), report.state.checkpoint);
    assert.deepEqual(JSON.parse(simulation.state_json()), report.state.snapshot);
    reports.push({
      name,
      input_frames: report.input_frames.length,
      exact_checkpoint: true,
      exact_snapshot: true,
    });
  } finally {
    simulation.free();
  }
}
writeFileSync(
  join(output, 'parity.json'),
  JSON.stringify({ passed: true, reports }, null, 2) + '\n',
);
console.log('Complete Android/Wasm checkpoints and snapshots match');
