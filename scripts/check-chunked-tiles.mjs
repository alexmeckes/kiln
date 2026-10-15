// Engine-only chunk geometry proof. Reuses SDK native + release-Wasm caches;
// no disposable game project or target copy. Reports include exact solver saves.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/chunk-acceptance');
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
  const common = ['--locked', '-p', 'engine_physics2d', '--example', 'chunked_tiles'];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const binary = 'target/wasm32-unknown-unknown/release/examples/chunked_tiles.wasm';
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    binary,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  const require = createRequire(import.meta.url);
  const wasmText = require(resolve(output, 'pkg/chunked_tiles.js')).run_chunked_tiles();
  writeFileSync(resolve(output, 'wasm.json'), wasmText);
  const wasm = JSON.parse(wasmText);
  assert.deepEqual(
    wasm,
    native,
    'Exact chunk residency, physical motor state and solver continuation',
  );
  assert(native.peak_resident <= 4);
  assert.equal(native.final.tick, 260);
  report.wasm_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, binary)))
    .digest('hex');
  report.peak_resident = native.peak_resident;
  report.scope =
    'Physical seam crossing, bounded chunk retirement, terrain neighbors, exact native/Wasm snapshots and solver checkpoints, restored continuation. No GPU claim.';
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
