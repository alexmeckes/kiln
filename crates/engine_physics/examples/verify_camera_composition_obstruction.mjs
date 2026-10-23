// Reuse the SDK Cargo target; bindings and evidence live in a fresh output directory.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { mkdirSync, readFileSync, statfsSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../../../', import.meta.url));
assert.equal(
  process.argv.length,
  3,
  'Usage: node crates/engine_physics/examples/verify_camera_composition_obstruction.mjs NEW_OUTPUT',
);
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const fixture = 'camera_composition_obstruction';
const report = {
  passed: false,
  fixture,
  scope:
    'Exact native/Node-Wasm complete checkpoints, snapshots, obstruction receipts and restored continuation; no GPU or device claim.',
};
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
  });
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  const bindgen = process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen');
  assert.equal(run(bindgen, ['--version'], true).trim(), 'wasm-bindgen 0.2.129');
  const common = ['--locked', '-p', 'engine_physics', '--example', fixture];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, native.error);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const wasmPath = resolve(root, `target/wasm32-unknown-unknown/release/examples/${fixture}.wasm`);
  run(bindgen, [wasmPath, '--target', 'nodejs', '--out-dir', resolve(output, 'pkg')]);
  writeFileSync(resolve(output, 'pkg/package.json'), '{"type":"commonjs"}\n');
  const binding = createRequire(import.meta.url)(resolve(output, `pkg/${fixture}.js`));
  const wasm = JSON.parse(binding.run_camera_composition_obstruction());
  writeFileSync(resolve(output, 'wasm.json'), JSON.stringify(wasm));
  assert.deepEqual(
    wasm,
    native,
    'Entire outputs must agree exactly, without omitted fields or tolerances',
  );
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, `target/debug/examples/${fixture}`)))
    .digest('hex');
  report.wasm_sha256 = createHash('sha256').update(readFileSync(wasmPath)).digest('hex');
  report.cases = native.result.cases.length;
  report.checks = native.result.checks;
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
