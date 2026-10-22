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
assert.equal(process.argv.length, 3, 'Usage: node scripts/check-atomic-components.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Exact every-boundary native dev/Node-Wasm release component-specific atomic insert/replace/remove with unrelated movement, durable receipts and complete JSON-restored continuation. Shared SDK targets; no game, device or performance claim.',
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
  const name = 'atomic_components';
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
  const actual = JSON.parse(binding.run_atomic_components());
  writeFileSync(resolve(output, 'wasm.json.gz'), gzipSync(JSON.stringify(actual)));
  assert.deepEqual(
    actual,
    native,
    'Every complete atomic-component snapshot/checkpoint, receipt and typed delivery must match native/Wasm',
  );
  // This is an actual checkpoint object inside the transport envelope, not a
  // JSON-encoded string being wrapped/stringified a second time.
  const pendingText = binding.pending_transport_checkpoint();
  const pending = JSON.parse(pendingText);
  assert(
    pending.checkpoint && pending.command && pending.reader,
    'Expected a pending checkpoint envelope',
  );
  assert.equal(typeof pending.checkpoint.checksum, 'string');
  assert(
    /"translation":\[1\.0,-0\.0,0\.0\]/.test(pendingText),
    'Negative control must contain integral float and signed-zero source numbers',
  );
  const normalizedText = JSON.stringify(pending);
  const normalized = JSON.parse(normalizedText);
  assert(
    /"translation":\[1,0,0\]/.test(normalizedText),
    'JavaScript must normalize the actual checkpoint numeric representation',
  );
  assert(!/"translation":\[1\.0,-0\.0,0\.0\]/.test(normalizedText));
  assert.equal(
    normalized.checkpoint.checksum,
    pending.checkpoint.checksum,
    'Transport must preserve the original checksum without repinning',
  );
  const transport = JSON.parse(binding.resume_transport_checkpoint(normalizedText));
  writeFileSync(
    resolve(output, 'browser-transport.json.gz'),
    gzipSync(
      JSON.stringify({
        pending_text: pendingText,
        normalized_text: normalizedText,
        result: transport,
      }),
    ),
  );
  assert.equal(transport.ok, true, JSON.stringify(transport));
  assert.equal(transport.result.passed, true);
  assert.deepEqual(
    transport.result,
    native.result.transport_expected,
    'Actual JavaScript stringify/parse checkpoint continuation must equal native expected complete states',
  );
  report.browser_transport_trace = 'browser-transport.json.gz';
  report.browser_transport = {
    passed: true,
    original_checksum_preserved: true,
    integral_float_and_signed_zero_representation_changed: true,
    continuation_boundaries: transport.result.samples.length,
  };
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
