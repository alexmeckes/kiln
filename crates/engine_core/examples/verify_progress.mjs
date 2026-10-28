// Actual native and Wasm execution must agree on the complete migration receipt,
// typed resource seeds, fresh startup snapshot, and recaptured current save.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';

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
    ['run', '--locked', '--quiet', '-j2', '-p', 'engine_core', '--example', 'progress_contract'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-j2',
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
const combined = native.result.host_sections;
assert.equal(combined.checkpoint.tick, 1);
assert.equal(combined.continued.tick, 2);
assert.deepEqual(combined.audit.system_gems, [17, 25]);
assert.deepEqual(combined.audit.system_messages, [['custom.note'], []]);
assert.deepEqual(combined.audit.calls.slice(0, 4), [
  ['engine.a_gems@1', 0, true, [2, 1]],
  ['engine.z_gems@1', 0, true, [3, 4]],
  ['engine.a_gems@1', 1, false, [2]],
  ['engine.z_gems@1', 1, false, [1]],
]);
assert.equal(combined.save.version, 2);
assert.deepEqual(combined.save.engine['engine.demo_ledger@1'].data, { gems: 25 });
assert.deepEqual(combined.prepared.resource_seeds['engine.demo_ledger@1'], {
  gems: 25,
  session: 0,
});
assert.equal(combined.fresh.tick, 0);
assert.deepEqual(combined.recaptured, combined.save);
const report = {
  ok: true,
  comparison:
    'Complete migration/progress receipts plus ordered host-channel callbacks, paused checkpoint continuation and fresh durable section seeds',
  from_version: native.result.save.schema_version,
  to_version: native.result.recaptured.schema_version,
  preparation_hash: native.result.prepared.preparation_hash,
  state_hash: native.result.snapshot.state_hash,
  host_sections: combined,
  build_identity: Object.fromEntries(
    [
      'Cargo.lock',
      'target/debug/examples/progress_contract',
      'target/progress-contract-node/progress_contract.js',
      'target/progress-contract-node/progress_contract_bg.wasm',
    ].map((path) => [
      path,
      createHash('sha256')
        .update(readFileSync(resolve(root, path)))
        .digest('hex'),
    ]),
  ),
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/progress-contract-conformance.json'),
  JSON.stringify(report, null, 2) + '\n',
);
console.log(JSON.stringify(report, null, 2));
