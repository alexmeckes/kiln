// Actual native and Wasm execution must agree on the complete migration receipt,
// typed resource seeds, fresh startup snapshot, and recaptured current save.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { mkdirSync, writeFileSync } from 'node:fs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const native = JSON.parse(
  run(
    'cargo',
    ['run', '--locked', '--quiet', '-p', 'engine_core', '--example', 'progress_contract'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_core',
  '--example',
  'progress_contract',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/progress_contract.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/progress-contract-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/progress-contract-node/progress_contract.js')).run_progress_demo(),
);
assert.equal(native.ok, true, JSON.stringify(native));
assert.deepEqual(wasm, native);
assert.equal(native.result.prepared.steps.length, 2);
assert.equal(native.result.snapshot.tick, 0);
assert.deepEqual(native.result.recaptured.data, { score: 17, unlocked: ['gate'] });
assert.equal(native.result.recaptured.schema_version, 3);
const report = {
  ok: true,
  comparison:
    'Complete migration receipt, typed resources, fresh startup snapshot and current progress save',
  from_version: native.result.save.schema_version,
  to_version: native.result.recaptured.schema_version,
  preparation_hash: native.result.prepared.preparation_hash,
  state_hash: native.result.snapshot.state_hash,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/progress-contract-conformance.json'),
  JSON.stringify(report, null, 2) + '\n',
);
console.log(JSON.stringify(report, null, 2));
