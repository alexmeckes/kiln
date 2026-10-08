// Run from any directory: node crates/engine_features/examples/verify_sprite_animation.mjs
// Exercises pooled sprite_animation, private seed sampling, saturation, pause, curves and atlases and exact restore through native and Wasm.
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
    timeout: 600_000,
    maxBuffer: 32 * 1024 * 1024,
  });
const native = JSON.parse(
  run(
    'cargo',
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'sprite_animation_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'sprite_animation_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/sprite_animation_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/sprite_animation-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/sprite_animation-node/sprite_animation_demo.js'),
  ).run_sprite_animation_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
assert.equal(native.result.observation_read_only, true);
assert.equal(native.result.checkpoint_roundtrip, true);
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result including catalog, complete snapshots and checkpoints, named frame sampling, hierarchy, pivots, flips, control commands, markers, completion and isolated preview',
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  observation_read_only: native.result.observation_read_only,
  frames: native.result.frames.length,
  preview_frame: native.result.preview.frame,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/sprite_animation-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/sprite_animation-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/sprite_animation-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
