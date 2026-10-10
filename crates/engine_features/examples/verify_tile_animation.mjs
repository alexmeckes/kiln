// Exact native/Wasm comparison of map clocks, sampled presentation and saved continuation.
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
    timeout: 900_000,
    maxBuffer: 32 * 1024 * 1024,
  });
const native = JSON.parse(
  run(
    'cargo',
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'tile_animation_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'tile_animation_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/tile_animation_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/tile_animation-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/tile_animation-node/tile_animation_demo.js'),
  ).run_tile_animation_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
for (const key of ['observation_read_only', 'checkpoint_roundtrip', 'zero_delta_preserved']) {
  assert.equal(native.result[key], true);
}
const result = {
  ok: true,
  comparison:
    'entire native/Wasm catalog, snapshots, checkpoints, tile presentation, terrain/base/frame decisions, unequal durations, pause/seek/restart, retained admission, saved continuation and isolated preview',
  frames: native.result.frames.length,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  observation_read_only: native.result.observation_read_only,
  zero_delta_preserved: native.result.zero_delta_preserved,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/tile_animation-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/tile_animation-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/tile_animation-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
