// Shared host-neutral controller contract; uses the repository's warm targets.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
assert.equal(process.argv.length, 3, 'Usage: node scripts/check-controllers.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const pkg = mkdtempSync(join(tmpdir(), 'engine-controllers-'));
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 16 * 1024 * 1024,
    env: { ...process.env, CARGO_BUILD_JOBS: '2', CARGO_TARGET_DIR: resolve(root, 'target') },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const report = {
  passed: false,
  scope:
    'Native/Wasm exact host-neutral player routing, sparse legacy slots, replacement release barrier, stale generation rejection. Physical device execution is separate.',
};
try {
  const common = ['--locked', '-p', 'engine_runtime', '--example', 'controllers'];
  const native = JSON.parse(run('cargo', ['run', '--quiet', ...common], true));
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    resolve(root, 'target/wasm32-unknown-unknown/release/examples/controllers.wasm'),
    '--target',
    'nodejs',
    '--out-dir',
    pkg,
  ]);
  writeFileSync(resolve(pkg, 'package.json'), '{"type":"commonjs"}\n');
  const wasm = JSON.parse(
    createRequire(import.meta.url)(resolve(pkg, 'controllers.js')).controller_contract_probe(),
  );
  assert.deepEqual(wasm, native);
  assert.equal(native.actions.actions.confirm, 0.75);
  assert.equal(native.rebound_actions.actions.confirm, 0);
  assert.equal(native.conflicts.length, 0);
  assert.equal(native.replay_count, 0);
  assert.equal(native.malformed_rejected, true);
  assert.equal(native.continued.tick, native.checkpoint.tick + 1);
  assert.equal(native.actions.actions.legacy, 0.75);
  assert.equal(native.actions.actions.move, -0.375);
  assert.equal(native.replacement_neutral, true);
  assert.equal(native.claim_released, true);
  assert.equal(native.stale_rejected, true);
  writeFileSync(resolve(output, 'native.json'), JSON.stringify(native, null, 2));
  writeFileSync(resolve(output, 'wasm.json'), JSON.stringify(wasm, null, 2));
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  rmSync(pkg, { recursive: true, force: true });
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
