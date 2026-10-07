// Dedicated Rapier2D native/Wasm proof. Complete parsed outputs, no tolerances.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { mkdirSync, writeFileSync } from 'node:fs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const output = resolve(root, 'target/physics2d-conformance');
mkdirSync(output, { recursive: true });
function run(program, args, capture = false) {
  return execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 32 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}
const common = ['--locked', '-p', 'engine_physics2d', '--example', 'physics2d_demo', '--release'];
const nativeText = run('cargo', ['run', '--quiet', ...common], true);
writeFileSync(resolve(output, 'native.json'), nativeText);
const native = JSON.parse(nativeText);
assert.equal(native.ok, true, JSON.stringify(native));
run('cargo', ['build', ...common, '--target', 'wasm32-unknown-unknown']);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/physics2d_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  resolve(output, 'pkg'),
]);
const require = createRequire(import.meta.url);
const wasmText = require(resolve(output, 'pkg/physics2d_demo.js')).run_physics2d_demo();
writeFileSync(resolve(output, 'wasm.json'), wasmText);
const wasm = JSON.parse(wasmText);
assert.deepEqual(wasm, native, 'Complete native/Wasm2D state and backend bytes must agree');
const report = {
  passed: true,
  scope:
    'Complete catalog, snapshots, opaque solver checkpoints, events and restored continuation; release native vs actual Wasm',
  ticks: native.result.samples.map((sample) => sample.snapshot.tick),
  continuation_tick: native.result.continuation.tick,
  state_hash: native.result.continuation.state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
};
writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
