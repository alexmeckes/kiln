// Engine-only expanded physical character proof. Reuses SDK native + release-Wasm caches;
// no disposable game project or target copy. Reports include exact solver saves.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/character-expansion-acceptance');
const example = 'character_expansion';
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
const report = { passed: false };
try {
  run('python3', [
    '-c',
    'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3, "At least 12 GiB free required"',
  ]);
  const common = ['--locked', '-p', 'engine_physics', '--example', example];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, JSON.stringify(native));
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const binary = `target/wasm32-unknown-unknown/release/examples/${example}.wasm`;
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    binary,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  const require = createRequire(import.meta.url);
  const wasmText = require(resolve(output, `pkg/${example}.js`))['run_character_expansion']();
  writeFileSync(resolve(output, 'wasm.json'), wasmText);
  const wasm = JSON.parse(wasmText);
  assert.deepEqual(
    wasm,
    native,
    'Exact gravity, pushing, ragdoll actuator/recovery/fitting snapshots and saves',
  );

  report.wasm_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, binary)))
    .digest('hex');
  report.cases = [
    'arbitrary_gravity',
    'rotated_foot_probe',
    'mass_capped_pushing',
    'contact_gated_balance',
    'three_recovery_choices',
    'pending_recovery_restore',
    'skeletal_collider_fitting',
  ];
  report.scope =
    'Exact native/Wasm expanded physics receipts, prepared collider fragments, snapshots and complete solver continuation. No game or GPU change.';
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
