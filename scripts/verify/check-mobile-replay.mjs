// Replay recorded mobile device input through the matching bundled Wasm runtime.
import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { pathToFileURL } from 'node:url';
const [outputArg, pkgArg] = process.argv.slice(2);
const output = resolve(outputArg);
const pkg = resolve(pkgArg);
const bindings = await import(pathToFileURL(join(pkg, 'engine_web.js')));
bindings.initSync({ module: readFileSync(join(pkg, 'engine_web_bg.wasm')) });
const scene = readFileSync(join(output, 'export/resources/player/scene.json'), 'utf8');
const reports = [];
// The lifecycle tapes replay their three named reports. Any other tape (ui-idle) replays every
// snapshot it wrote, and must have written at least one.
const lifecycle = existsSync(join(output, 'background.json'));
const names = lifecycle
  ? ['background', 'resumed', 'relaunched']
  : readdirSync(output)
      .filter((file) => file.endsWith('.json'))
      .map((file) => file.slice(0, -5))
      .filter((name) => {
        const report = JSON.parse(readFileSync(join(output, `${name}.json`)));
        return Array.isArray(report.input_frames) && report.initial_checkpoint !== undefined;
      })
      .sort();
assert.ok(names.length > 0, `No device reports to replay in ${output}`);
for (const name of names) {
  const report = JSON.parse(readFileSync(join(output, `${name}.json`)));
  assert.equal(report.error, null);
  assert.equal(report.trace_truncated, false, 'Complete device trace is required');
  const simulation = bindings.WasmSimulation.from_checkpoint(
    scene,
    JSON.stringify(report.initial_checkpoint),
  );
  try {
    assert.equal(simulation.uses_full_validation(), true, 'Shadow replay requires Full validation');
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
console.log('Complete mobile/Wasm checkpoints and snapshots match');
