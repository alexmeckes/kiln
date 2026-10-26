// Shared SDK cache only: no game project, independent target, renderer or device.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync, statfsSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
const root = fileURLToPath(new URL('../', import.meta.url));
const timeoutMs = 600_000;
const maxBuffer = 256 * 1024 * 1024;
assert.equal(
  process.argv.length,
  3,
  'Usage: node scripts/check-composition-scaling.mjs NEW_OUTPUT',
);
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Native release/Node-Wasm release exact complete snapshots and checkpoints at every tick of 8/32/64-actor composed workloads, including every continuation tick after five save points. Timing is excluded. CPU-only sprite source; no renderer/device claim.',
  storage: { shared_sdk_target: resolve(root, 'target'), disposable_projects: 0 },
  wasm_worker: { timeout_ms: timeoutMs, max_stdout_bytes: maxBuffer, status: 'not_started' },
};
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: timeoutMs,
    maxBuffer,
    env: { ...process.env, CARGO_BUILD_JOBS: '2', CARGO_TARGET_DIR: resolve(root, 'target') },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  const fixture = 'composition_scaling_demo';
  const common = ['--locked', '-p', 'engine_physics2d', '--example', fixture, '--release'];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json.gz'), gzipSync(nativeText));
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, native.error);
  assert.equal(native.result.passed, true);
  assert.equal(native.result.ticks, 72);
  assert.deepEqual(
    native.result.trials.map((t) => t.actors),
    [8, 32, 64],
  );
  for (const trial of native.result.trials) {
    assert.equal(trial.samples.length, 72);
    assert.deepEqual(trial.restore_points, [1, 12, 33, 34, 60]);
    assert.equal(trial.assertions.spawned, trial.actors);
    assert.equal(trial.assertions.destroyed, trial.actors / 2);
  }
  run('cargo', ['build', ...common, '--target', 'wasm32-unknown-unknown']);
  const wasm = resolve(root, `target/wasm32-unknown-unknown/release/examples/${fixture}.wasm`);
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    wasm,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  writeFileSync(resolve(output, 'pkg/package.json'), '{"type":"commonjs"}\n');
  // A synchronous Wasm export cannot be interrupted by a timer in this process.
  // Run it in a separate Node process so execFileSync owns the wall-time bound;
  // timeout/failure returns only after the worker has exited, preserving native evidence.
  report.wasm_worker.status = 'running';
  let wasmText;
  try {
    wasmText = run(
      process.execPath,
      [
        '--input-type=commonjs',
        '-e',
        'process.stdout.write(require(process.argv[1]).run_composition_scaling_demo());',
        resolve(output, `pkg/${fixture}.js`),
      ],
      true,
    );
    report.wasm_worker.status = 'completed';
  } catch (error) {
    report.wasm_worker.status = error.code === 'ETIMEDOUT' ? 'timed_out' : 'failed';
    report.wasm_worker.error_code = error.code ?? null;
    report.wasm_worker.signal = error.signal ?? null;
    throw error;
  }
  writeFileSync(resolve(output, 'wasm.json.gz'), gzipSync(wasmText));
  const actual = JSON.parse(wasmText);
  assert.deepEqual(
    actual,
    native,
    'Every complete state and solver checkpoint must match native/Wasm',
  );
  report.evidence = ['native.json.gz', 'wasm.json.gz'];
  report.trials = native.result.trials.map(({ actors, assertions, restore_points, samples }) => ({
    actors,
    assertions,
    restore_points,
    complete_samples: samples.length,
    compared_restored_continuation_ticks: restore_points.reduce(
      (total, tick) => total + 72 - tick,
      0,
    ),
  }));
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, `target/release/examples/${fixture}`)))
    .digest('hex');
  report.wasm_sha256 = createHash('sha256').update(readFileSync(wasm)).digest('hex');
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  // All child executions are synchronous and exited. No disposable project was
  // created; the actively developed SDK cache must not be torn down by this proof.
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
