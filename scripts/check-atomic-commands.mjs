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
assert.equal(process.argv.length, 3, 'Usage: node scripts/check-atomic-commands.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Exact every-boundary native dev/Node-Wasm release atomic component/resource/entity/message commands, durable receipts and complete JSON-restored continuation. Shared SDK targets; no game, device or performance claim.',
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
  const name = 'atomic_commands';
  const common = ['--locked', '-p', 'engine_core', '--example', name];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json.gz'), gzipSync(nativeText));
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.passed, true);
  assert.equal(native.result.trials.length, 8);
  for (const trial of native.result.trials) assert.equal(trial.samples.length, 8);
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
  const actual = JSON.parse(binding.run_atomic_commands());
  writeFileSync(resolve(output, 'wasm.json.gz'), gzipSync(JSON.stringify(actual)));
  assert.deepEqual(
    actual,
    native,
    'Every complete atomic-command snapshot/checkpoint, receipt and typed delivery must match native/Wasm',
  );
  report.native_trace = 'native.json.gz';
  report.wasm_trace = 'wasm.json.gz';
  report.assertions = native.result.assertions;
  report.metrics = native.result.metrics;
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, `target/debug/examples/${name}`)))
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
