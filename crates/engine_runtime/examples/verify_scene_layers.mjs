// Full native/Wasm world-composition comparison; no rendering or game fixture.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { mkdirSync, writeFileSync } from 'node:fs';
const root = fileURLToPath(new URL('../../../', import.meta.url));
const output = resolve(root, 'target/scene-layers-conformance');
mkdirSync(output, { recursive: true });
function run(program, args, capture = false) {
  return execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 900_000,
    maxBuffer: 64 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}
const common = [
  '--locked',
  '-j3',
  '-p',
  'engine_runtime',
  '--example',
  'scene_layers',
  '--release',
];
const nativeText = run('cargo', ['run', '--quiet', ...common], true);
writeFileSync(resolve(output, 'native.json'), nativeText);
const native = JSON.parse(nativeText);
assert.equal(native.ok, true, JSON.stringify(native));
run('cargo', ['build', ...common, '--target', 'wasm32-unknown-unknown']);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/scene_layers.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  resolve(output, 'pkg'),
]);
const require = createRequire(import.meta.url);
const wasmText = require(resolve(output, 'pkg/scene_layers.js')).run_scene_layers();
writeFileSync(resolve(output, 'wasm.json'), wasmText);
assert.deepEqual(
  JSON.parse(wasmText),
  native,
  'Every composed snapshot and solver checkpoint must match',
);
const report = {
  passed: true,
  scope:
    'Exact catalogs, snapshots and checkpoints: atomic additive admission, cross-layer physics contacts, persistent groups, travel and save continuation',
  settled_tick: native.result.settled.session_tick,
  returned_scene: native.result.returned.active_scene,
};
writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
