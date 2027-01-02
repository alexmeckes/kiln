// Replay the input trace of one or more lab runs' full-state reports through the matching Wasm
// runtime: the check-mobile-replay.mjs algorithm (restore `initial_checkpoint`, replay
// `input_frames`, deep-equal the final checkpoint and snapshot) for named full reports.
//
//   node scripts/device-lab/replay_report.mjs EXPORT_DIR PKG_DIR REPORT.json [REPORT.json ...]
//
// EXPORT_DIR is the export of the app that produced the reports (`resources/player/scene.json`),
// PKG_DIR the `web/pkg` built from the same engine. Writes `parity.json` next to the first report:
// `{passed, reports: [{name, input_frames, exact_checkpoint, exact_snapshot}]}`, the shape
// `acceptance.py attach-parity` takes. Exits 1, with `passed: false` and the reason, on any mismatch.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [exportArg, pkgArg, ...reportArgs] = process.argv.slice(2);
if (!exportArg || !pkgArg || reportArgs.length === 0) {
  console.error('usage: replay_report.mjs EXPORT_DIR PKG_DIR REPORT.json [REPORT.json ...]');
  process.exit(2);
}
const exportDir = resolve(exportArg);
const pkg = resolve(pkgArg);
const reportPaths = reportArgs.map((path) => resolve(path));
const parityPath = join(dirname(reportPaths[0]), 'parity.json');
const reports = [];

try {
  const bindings = await import(pathToFileURL(join(pkg, 'engine_web.js')));
  bindings.initSync({ module: readFileSync(join(pkg, 'engine_web_bg.wasm')) });
  const scene = readFileSync(join(exportDir, 'resources/player/scene.json'), 'utf8');
  for (const path of reportPaths) {
    const name = basename(path).replace(/\.json$/, '');
    const report = JSON.parse(readFileSync(path));
    assert.equal(report.error, null, `${name}: the run recorded an error`);
    assert.equal(report.trace_truncated, false, `${name}: a complete input trace is required`);
    const simulation = bindings.WasmSimulation.from_checkpoint(
      scene,
      JSON.stringify(report.initial_checkpoint),
    );
    try {
      assert.equal(
        simulation.uses_full_validation?.(),
        true,
        `${name}: rebuild the package; replay requires Full validation`,
      );
      for (const input of report.input_frames) simulation.action_step(1, JSON.stringify(input));
      assert.deepEqual(
        JSON.parse(simulation.checkpoint_json()),
        report.state.checkpoint,
        `${name}: checkpoint differs`,
      );
      assert.deepEqual(
        JSON.parse(simulation.state_json()),
        report.state.snapshot,
        `${name}: snapshot differs`,
      );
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
  writeFileSync(parityPath, JSON.stringify({ passed: true, reports }, null, 2) + '\n');
  console.log(`Complete lab/Wasm checkpoints and snapshots match (${reports.length} reports)`);
} catch (error) {
  writeFileSync(
    parityPath,
    JSON.stringify({ passed: false, reports, error: String(error.message ?? error) }, null, 2) +
      '\n',
  );
  console.error(String(error.message ?? error));
  process.exit(1);
}
