// Engine-only recipe proof: reuses SDK native/release-Wasm caches, no game build.
// Fresh output retains complete saves and reports. No browser/GPU claim.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/controllable-character');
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
const report = {
  passed: false,
  scope:
    'Exact native/Wasm recipe movement, sprite selection, camera, HUD, pause, respawn edges and full saved solver continuation. Headless mapped input; no browser device or GPU claim.',
};
try {
  run('python3', [
    '-c',
    'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3, "At least 12 GiB free required"',
  ]);
  const common = ['--locked', '-p', 'engine_runtime', '--example', 'controllable_character'];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  assert.equal(native.passed, true);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const binary = resolve(
    root,
    'target/wasm32-unknown-unknown/release/examples/controllable_character.wasm',
  );
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    binary,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  const require = createRequire(import.meta.url);
  const wasmText = require(
    resolve(output, 'pkg/controllable_character.js'),
  ).run_controllable_character();
  writeFileSync(resolve(output, 'wasm.json'), wasmText);
  assert.deepEqual(
    JSON.parse(wasmText),
    native,
    'Full recipe checkpoints and snapshots must match exactly',
  );
  report.wasm_sha256 = createHash('sha256').update(readFileSync(binary)).digest('hex');
  report.checks = native.checks;
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
