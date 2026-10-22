// Shared SDK native dev + release Node-Wasm; no game or private target/cache.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { mkdirSync, readFileSync, statfsSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
const root = fileURLToPath(new URL('../', import.meta.url));
assert.equal(
  process.argv.length,
  3,
  'Usage: node scripts/check-perception-budgeted.mjs NEW_OUTPUT',
);
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  cases: [],
  scope:
    'Exact every-tick native dev/Node-Wasm release physical XY/XYZ snapshot, full solver checkpoint, dated sight freshness and restored continuation. Shared SDK targets; no device or wall-time performance claim.',
};
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 128 * 1024 * 1024,
    env: { ...process.env, CARGO_BUILD_JOBS: '2', CARGO_TARGET_DIR: resolve(root, 'target') },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  for (const [crate, name] of [
    ['engine_physics2d', 'perception_budgeted2d'],
    ['engine_physics', 'perception_budgeted3d'],
  ]) {
    const dir = resolve(output, name);
    mkdirSync(dir);
    const common = ['--locked', '-p', crate, '--example', name];
    console.error(`${name}: build and run native fixture`);
    const nativeText = run('cargo', ['run', '--quiet', ...common], true);
    writeFileSync(resolve(dir, 'native.json.gz'), gzipSync(nativeText));
    const native = JSON.parse(nativeText);
    assert.equal(native.ok, true, JSON.stringify(native));
    assert.equal(native.result.trials.length, 8);
    for (const trial of native.result.trials) {
      assert.equal(trial.restored_ticks, 16);
      assert.equal(trial.samples.length, 16);
    }
    console.error(`${name}: build release Wasm fixture`);
    run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
    const wasm = resolve(root, `target/wasm32-unknown-unknown/release/examples/${name}.wasm`);
    run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
      wasm,
      '--target',
      'nodejs',
      '--out-dir',
      resolve(dir, 'pkg'),
    ]);
    writeFileSync(resolve(dir, 'pkg/package.json'), '{"type":"commonjs"}\n');
    const binding = createRequire(import.meta.url)(resolve(dir, `pkg/${name}.js`));
    console.error(`${name}: compare complete native/Wasm continuation`);
    const actual = JSON.parse(binding.run_perception_budgeted());
    writeFileSync(resolve(dir, 'wasm.json.gz'), gzipSync(JSON.stringify(actual)));
    assert.deepEqual(
      actual,
      native,
      'Complete solver/state/freshness samples must match native/Wasm',
    );
    report.cases.push({
      name,
      passed: true,
      native_trace: `${name}/native.json.gz`,
      wasm_trace: `${name}/wasm.json.gz`,
      assertions: native.result.assertions,
      metrics: native.result.metrics,
      native_sha256: createHash('sha256')
        .update(readFileSync(resolve(root, `target/debug/examples/${name}`)))
        .digest('hex'),
      wasm_sha256: createHash('sha256').update(readFileSync(wasm)).digest('hex'),
    });
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 12000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
