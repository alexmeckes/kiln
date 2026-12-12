// Run from any directory: node crates/engine_features/examples/verify_rig_camera.mjs
// Exercises hierarchy rigs, interrupted crossfades and follow/orbit cameras through actual native and Wasm builds.
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { mkdirSync, writeFileSync } from 'node:fs';
import assert from 'node:assert/strict';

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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'rig_camera_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'rig_camera_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/rig_camera_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/rig-camera-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/rig-camera-node/rig_camera_demo.js')).run_rig_camera_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
const result = {
  ok: true,
  comparison:
    'entire parsed native and Wasm result, including catalog, five complete frames, camera state, marker events, checkpoint roundtrip and direct digest equality before and after restore',
  tick: native.result.frames.at(-1).tick,
  state_hash: native.result.frames.at(-1).state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  systems: native.result.catalog.systems.map((system) => system.name),
  actions: native.result.catalog.actions,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/rig-camera-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
