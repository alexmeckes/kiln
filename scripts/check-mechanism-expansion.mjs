// SDK engine fixtures only: reuse native dev and release Wasm; no game caches.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/mechanism-expansion-acceptance');
mkdirSync(output, { recursive: false });
function run(program, args, capture = false) {
  return execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600000,
    maxBuffer: 64 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}
const report = { passed: false, cases: [] };
try {
  run('python3', [
    '-c',
    'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3, "At least12GiB free required"',
  ]);
  for (const [crate, name, method] of [
    ['engine_physics', 'rope_break', 'run_rope_break'],
    ['engine_physics2d', 'rope_break', 'run_rope_break'],
    ['engine_physics2d', 'carrier_motion', 'run_carrier_motion'],
    ['engine_physics2d', 'physics2d_demo', 'run_physics2d_demo'],
  ]) {
    const dir = resolve(output, `${crate}-${name}`);
    mkdirSync(dir);
    const common = ['--locked', '-p', crate, '--example', name];
    const nativeText = run('cargo', ['run', '--quiet', ...common], true);
    writeFileSync(resolve(dir, 'native.json'), nativeText);
    const native = JSON.parse(nativeText);
    assert.equal(native.ok, true, JSON.stringify(native));
    run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
    const binary = `target/wasm32-unknown-unknown/release/examples/${name}.wasm`;
    run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
      binary,
      '--target',
      'nodejs',
      '--out-dir',
      resolve(dir, 'pkg'),
    ]);
    const require = createRequire(import.meta.url);
    const wasmText = require(resolve(dir, `pkg/${name}.js`))[method]();
    writeFileSync(resolve(dir, 'wasm.json'), wasmText);
    assert.deepEqual(
      JSON.parse(wasmText),
      native,
      'Exact complete physics snapshots and solver checkpoints',
    );
    report.cases.push({
      crate,
      name,
      passed: true,
      wasm_sha256: createHash('sha256')
        .update(readFileSync(resolve(root, binary)))
        .digest('hex'),
    });
  }
  report.passed = true;
  report.scope =
    'Exact native/Wasm rope slack/tension, break latches, repair and saved continuation in 2D/3D; rotating/fast carriers, ceiling obstruction and the full legacy2D physics fixture. No rendering claim.';
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
