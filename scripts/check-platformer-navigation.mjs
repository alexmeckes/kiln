// Engine-only physical routing proof. Reuses SDK native + release-Wasm caches;
// no disposable game project or target copy. Reports include exact solver saves.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/platformer-acceptance');
mkdirSync(output, { recursive: false });
function run(program, args, capture = false) {
  return execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}
const report = { passed: false };
try {
  run('python3', [
    '-c',
    'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3, "At least 12 GiB free required"',
  ]);
  const common = ['--locked', '-p', 'engine_physics2d', '--example', 'platformer_navigation'];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const binary = 'target/wasm32-unknown-unknown/release/examples/platformer_navigation.wasm';
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    binary,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  const require = createRequire(import.meta.url);
  const wasmText = require(
    resolve(output, 'pkg/platformer_navigation.js'),
  ).run_platformer_navigation();
  writeFileSync(resolve(output, 'wasm.json'), wasmText);
  const wasm = JSON.parse(wasmText);
  assert.deepEqual(
    wasm,
    native,
    'Exact routing decisions, physical motor state and solver continuation',
  );
  assert.equal(native.cases.length, 5);
  assert(native.cases.every((trial) => trial.restored));
  report.wasm_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, binary)))
    .digest('hex');
  report.cases = native.cases.map((trial) => ({
    kind: trial.kind,
    phases: trial.phases,
    final_tick: trial.final.tick,
    restored: trial.restored,
  }));
  report.scope =
    'Walk, jump, one-way drop, vertical elevator and horizontal ferry; complete native/Wasm snapshots, catalog and solver checkpoints, exact mid-traversal restored continuation. No GPU claim.';
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
