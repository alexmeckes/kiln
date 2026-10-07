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
const result = {
  ok: true,
  comparison:
    'entire parsed native and Wasm result: catalog, seven complete state/presentation/event frames, local weights, clocks, pause/seek/restart and checkpoint continuation',
  tick: native.result.frames.at(-1).tick,
  state_hash: native.result.frames.at(-1).state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  systems: native.result.catalog.systems.map((system) => system.name),
  actions: native.result.catalog.actions,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/animation-blend-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
