// Shared SDK targets only. Compare complete physical fixture state on native/Wasm.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { mkdirSync, readFileSync, writeFileSync, statfsSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
assert.equal(
  process.argv.length,
  3,
  'Usage: node scripts/check-navigation2d-budgeted.mjs NEW_OUTPUT',
);
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Exact native dev/Node-Wasm release snapshots, complete solver checkpoints and saved continuation. No device, GPU or wall-time performance claim.',
};
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
    env: {
      ...process.env,
      CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS || '2',
      CARGO_TARGET_DIR: resolve(root, 'target'),
    },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  const fixture = 'navigation2d_budgeted_demo';
  const common = ['--locked', '-p', 'engine_physics2d', '--example', fixture];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.trials.length, 9);
  for (const trial of native.result.trials) assert.equal(trial.restored_ticks, 240);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const wasm = resolve(root, `target/wasm32-unknown-unknown/release/examples/${fixture}.wasm`);
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    wasm,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  writeFileSync(resolve(output, 'pkg/package.json'), '{"type":"commonjs"}\n');
  const binding = createRequire(import.meta.url)(resolve(output, `pkg/${fixture}.js`));
  const actual = JSON.parse(binding.run_navigation2d_budgeted_demo());
  writeFileSync(resolve(output, 'wasm.json'), JSON.stringify(actual));
  assert.deepEqual(actual, native, 'Complete checkpoints and sampled navigation must match');
  report.assertions = native.result.assertions;
  report.metrics = native.result.metrics;
  report.trials = native.result.trials.map(({ kind, restored_ticks }) => ({
    kind,
    restored_ticks,
  }));
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, `target/debug/examples/${fixture}`)))
    .digest('hex');
  report.wasm_sha256 = createHash('sha256').update(readFileSync(wasm)).digest('hex');
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
