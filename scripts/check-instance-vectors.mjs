// Bounded shared-cache native/Wasm proof. Keeps only JSON evidence outside target.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { resolve } from 'node:path';
import { argumentsMap } from './performance-browser.mjs';
const options = argumentsMap();
assert(options.has('output'), 'Use --output NEW_DIRECTORY');
const output = resolve(String(options.get('output')));
mkdirSync(output, { recursive: false });
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const native = JSON.parse(
  run(
    'cargo',
    ['run', '-p', 'engine_model', '--example', 'instance_vectors', '--locked', '-j2', '--quiet'],
    true,
  ),
);
run('cargo', [
  'build',
  '-p',
  'engine_model',
  '--example',
  'instance_vectors',
  '--target',
  'wasm32-unknown-unknown',
  '--locked',
  '-j2',
]);
run(process.env.WASM_BINDGEN || resolve('.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/debug/examples/instance_vectors.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/instance-vectors-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve('target/instance-vectors-node/instance_vectors.js')).instance_vectors(),
);
assert.deepEqual(wasm, native, 'Complete native/Wasm f32 bit vectors differ');
assert.equal(native.table_records, 1300);
assert.equal(native.restore_equal, true);
const report = {
  passed: true,
  build_identity: Object.fromEntries(
    [
      'Cargo.lock',
      'crates/engine_model/src/instances.rs',
      'crates/engine_model/examples/instance_vectors.rs',
      'target/debug/examples/instance_vectors',
      'target/wasm32-unknown-unknown/debug/examples/instance_vectors.wasm',
      'target/instance-vectors-node/instance_vectors.js',
      'target/instance-vectors-node/instance_vectors_bg.wasm',
    ].map((path) => [path, createHash('sha256').update(readFileSync(path)).digest('hex')]),
  ),
  scope: 'Exact f32 bits for table codec and integer-age burst transforms; no GPU claim',
  samples: native.vectors.length,
  data: native,
};
writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ passed: true, samples: report.samples, scope: report.scope }));
