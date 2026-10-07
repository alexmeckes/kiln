// Run from any directory: node crates/engine_features/examples/verify_animation_blend.mjs
// Exercises masked pose graphs, changing 1D weights, independent clocks and exact paused restore through native and Wasm.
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'animation_blend_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'animation_blend_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/animation_blend_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/animation-blend-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/animation-blend-node/animation_blend_demo.js'),
  ).run_animation_blend_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
assert.equal(native.result.override.checkpoint_roundtrip, true);
assert.equal(native.result.additive.checkpoint_roundtrip, true);
assert.equal(native.result.blend_2d.checkpoint_roundtrip, true);
const result = {
  ok: true,
  comparison:
    'entire parsed native and Wasm result: catalogs, 14 legacy 1D/layer frames plus 9 complete 2D blend snapshots/checkpoints, root displacement, local weights, clocks, pause/seek/restart and exact continuation',
  tick: native.result.override.frames.at(-1).tick,
  state_hash: native.result.override.frames.at(-1).state_hash,
  checkpoint_roundtrip: native.result.override.checkpoint_roundtrip,
  additive: {
    tick: native.result.additive.frames.at(-1).tick,
    state_hash: native.result.additive.frames.at(-1).state_hash,
    checkpoint_roundtrip: native.result.additive.checkpoint_roundtrip,
  },
  blend_2d: {
    ticks: native.result.blend_2d.frames.map((frame) => frame.snapshot.tick),
    continuation_tick: native.result.blend_2d.continuation.tick,
    state_hash: native.result.blend_2d.continuation.state_hash,
    checkpoint_roundtrip: native.result.blend_2d.checkpoint_roundtrip,
  },
  systems: native.result.override.catalog.systems.map((system) => system.name),
  actions: native.result.override.catalog.actions,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/animation-blend-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/animation-blend-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/animation-blend-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
