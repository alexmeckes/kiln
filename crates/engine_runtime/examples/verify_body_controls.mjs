// Shared SDK native dev + release Node-Wasm. No game or private build cache.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { mkdirSync, readFileSync, statfsSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
const root = fileURLToPath(new URL('../../../', import.meta.url));
assert.equal(
  process.argv.length,
  3,
  'Usage: node crates/engine_runtime/examples/verify_body_controls.mjs NEW_OUTPUT',
);
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Complete native-dev/release-Node-Wasm 2D/3D body controls: mass/inertia oracles, forces, pause, cancellation, destruction, wake and saved continuation. No game, GPU, device or performance claim.',
};
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
    env: { ...process.env, CARGO_BUILD_JOBS: '2', CARGO_TARGET_DIR: resolve(root, 'target') },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  const bindgen = process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen');
  assert.equal(run(bindgen, ['--version'], true).trim(), 'wasm-bindgen 0.2.129');
  const common = ['--locked', '-p', 'engine_runtime', '--example', 'body_controls'];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json.gz'), gzipSync(nativeText));
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.passed, true);
  assert.deepEqual(
    native.result.trials.map((t) => t.dimension),
    [2, 3],
  );
  assert.deepEqual(
    native.result.sleeping.map((t) => t.dimension),
    [2, 3],
  );
  for (const trial of native.result.sleeping) {
    assert.equal(trial.samples.length, 3);
    assert(trial.samples.every((s) => s.observation?.checkpoint && s.observation?.snapshot));
  }
  for (const trial of native.result.trials) {
    assert(trial.samples.length >= 14, 'Require complete motion and lifecycle traces');
    for (const sample of trial.samples) {
      assert(
        sample.observation?.checkpoint && sample.observation?.snapshot,
        'Require full states, not presentation-only summaries',
      );
    }
  }
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const wasm = resolve(root, 'target/wasm32-unknown-unknown/release/examples/body_controls.wasm');
  run(bindgen, [wasm, '--target', 'nodejs', '--out-dir', resolve(output, 'pkg')]);
  writeFileSync(resolve(output, 'pkg/package.json'), '{"type":"commonjs"}\n');
  const binding = createRequire(import.meta.url)(resolve(output, 'pkg/body_controls.js'));
  const actual = JSON.parse(binding.run_body_controls());
  writeFileSync(resolve(output, 'wasm.json.gz'), gzipSync(JSON.stringify(actual)));
  assert.deepEqual(
    actual,
    native,
    'Complete body-control snapshots/checkpoints must match native/Wasm',
  );
  report.trials = native.result.trials.map((t) => ({
    dimension: t.dimension,
    boundaries: t.samples.length,
  }));
  report.sleeping = native.result.sleeping.map((t) => ({
    dimension: t.dimension,
    boundaries: t.samples.length,
  }));
  report.assertions = native.result.assertions;
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, 'target/debug/examples/body_controls')))
    .digest('hex');
  report.wasm_sha256 = createHash('sha256').update(readFileSync(wasm)).digest('hex');
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
