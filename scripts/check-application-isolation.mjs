// Existing motion fixture, shared SDK cache, temporary bindgen files only.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  statfsSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
assert.equal(
  process.argv.length,
  3,
  'Usage: node scripts/check-application-isolation.mjs NEW_OUTPUT',
);
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'CPU state/catalog/save parity and compiled executable bytes; no device or frame-rate claim',
  variants: [],
};
const invoke = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 32 * 1024 * 1024,
    env: { ...process.env, CARGO_BUILD_JOBS: '2', CARGO_TARGET_DIR: resolve(root, 'target') },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const fixture = 'application_isolation';
let scratch;
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  invoke('python3', ['scripts/clean-test-artifacts.py', '--check'], true);
  invoke('python3', ['scripts/check-arena-isolation.py']);
  scratch = mkdtempSync(resolve(tmpdir(), 'engine-application-isolation-'));
  let previous;
  for (const bundled of [false, true]) {
    const name = bundled ? 'bundled' : 'generic';
    const common = [
      '--locked',
      '-p',
      'engine_runtime',
      '--example',
      fixture,
      '--release',
      '--no-default-features',
    ];
    if (bundled) common.push('--features', 'bundled-arena');
    const nativeText = invoke('cargo', ['run', '--quiet', ...common], true);
    const native = JSON.parse(nativeText);
    assert.equal(native.passed, true);
    assert.equal(native.bundled_arena, bundled);
    assert.equal(native.samples.length, 13);
    assert.equal(native.continuation_ticks, 7);
    const executable = resolve(
      root,
      `target/release/examples/${fixture}${process.platform === 'win32' ? '.exe' : ''}`,
    );
    const binary = readFileSync(executable);
    writeFileSync(resolve(output, `${name}-native.json`), nativeText);
    invoke('cargo', ['build', ...common, '--target', 'wasm32-unknown-unknown']);
    const wasm = resolve(root, `target/wasm32-unknown-unknown/release/examples/${fixture}.wasm`);
    const bindings = resolve(scratch, name);
    invoke(
      process.env.WASM_BINDGEN ||
        resolve(root, `.tools/bin/wasm-bindgen${process.platform === 'win32' ? '.exe' : ''}`),
      [wasm, '--target', 'nodejs', '--out-dir', bindings],
    );
    const wasmText = invoke(
      process.execPath,
      [
        '-e',
        'process.stdout.write(require(process.argv[1]).run_fixture())',
        resolve(bindings, `${fixture}.js`),
      ],
      true,
    );
    assert.deepEqual(JSON.parse(wasmText), native);
    writeFileSync(resolve(output, `${name}-wasm.json`), wasmText);
    if (previous) {
      assert.deepEqual(native.catalog, previous.catalog);
      assert.deepEqual(native.samples, previous.samples);
    }
    previous = native;
    report.variants.push({
      name,
      native_bytes: binary.length,
      native_sha256: createHash('sha256').update(binary).digest('hex'),
      wasm_bytes: statSync(wasm).size,
      wasm_sha256: createHash('sha256').update(readFileSync(wasm)).digest('hex'),
      fallback_components: native.fallback_components,
      samples: native.samples.length,
      continuation_ticks: native.continuation_ticks,
    });
  }
  invoke('python3', ['scripts/clean-test-artifacts.py', '--check'], true);
  report.passed = true;
} catch (error) {
  report.error = String(error);
  throw error;
} finally {
  let cleanupError;
  try {
    if (scratch) rmSync(scratch, { recursive: true, force: true });
  } catch (error) {
    cleanupError = error;
    report.passed = false;
    report.cleanup_error = String(error);
  }
  report.storage = {
    shared_sdk_target: resolve(root, 'target'),
    disposable_projects: 0,
    temporary_bindings_removed: scratch !== undefined && cleanupError === undefined,
  };
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
  if (cleanupError) throw cleanupError;
}
console.log(JSON.stringify(report, null, 2));
