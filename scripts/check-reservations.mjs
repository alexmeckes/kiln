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
assert.equal(process.argv.length, 3, 'Usage: node scripts/check-reservations.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Exact every-boundary native dev/Node-Wasm release FIFO capacity, scoped cancellation, claimant/pool incarnation expiry and complete JSON-restored continuation; atomic grant preconditions reject mixed effects after invalidation. Shared SDK targets; no game, device or performance claim.',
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
  run('python3', ['scripts/clean-test-artifacts.py', '--check']);
  const bindgen = process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen');
  const expected = readFileSync(resolve(root, 'Cargo.lock'), 'utf8').match(
    /name = "wasm-bindgen"\nversion = "([^"]+)"/,
  )[1];
  assert.equal(run(bindgen, ['--version'], true).trim(), `wasm-bindgen ${expected}`);
  const name = 'reservations';
  const common = ['--locked', '-p', 'engine_core', '--example', name];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json.gz'), gzipSync(nativeText));
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.passed, true);
  assert.equal(native.result.trials.length, 8);
  for (const trial of native.result.trials) assert.equal(trial.samples.length, 8);
  assert.equal(native.result.atomic_guards.passed, true);
  assert.equal(native.result.atomic_guards.trials.length, 12);
  for (const trial of native.result.atomic_guards.trials) assert.equal(trial.samples.length, 4);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const wasm = resolve(root, `target/wasm32-unknown-unknown/release/examples/${name}.wasm`);
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    wasm,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  writeFileSync(resolve(output, 'pkg/package.json'), '{"type":"commonjs"}\n');
  const binding = createRequire(import.meta.url)(resolve(output, `pkg/${name}.js`));
  const actual = JSON.parse(binding.run_reservations());
  writeFileSync(resolve(output, 'wasm.json.gz'), gzipSync(JSON.stringify(actual)));
  assert.deepEqual(
    actual,
    native,
    'Every complete reservation/scope snapshot and checkpoint must match native/Wasm',
  );
  report.native_trace = 'native.json.gz';
  report.wasm_trace = 'wasm.json.gz';
  report.assertions = [
    ...native.result.assertions,
    'atomic_grant_preconditions_before_mixed_effects',
    'paused_and_saved_stale_guards_do_not_renew',
    'guard_does_not_consume_grant',
    'competing_batches_preserve_existing_cas',
  ];
  report.metrics = {
    ...native.result.metrics,
    atomic_guard_cases: 12,
    atomic_guard_boundaries_each: 4,
  };
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, `target/debug/examples/${name}`)))
    .digest('hex');
  report.wasm_sha256 = createHash('sha256').update(readFileSync(wasm)).digest('hex');
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  // This proof owns no project target. Keep the SDK cache; the helper explicitly
  // records that no disposable project exists rather than cleaning the repository.
  report.cleanup = JSON.parse(
    run(
      'python3',
      [
        '-c',
        'import sys,json;sys.path.insert(0,"scripts");from build_storage import finish_proof;print(json.dumps(finish_proof(sys.argv[1])))',
        output,
      ],
      true,
    ),
  );
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
