// Compare complete GPU particle saved inputs, composed presentation, checkpoints and continuation.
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'gpu_particles'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'gpu_particles',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/gpu_particles.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/gpu_particles-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/gpu_particles-node/gpu_particles.js')).run_gpu_particles(),
);
assert.equal(native.ok, true, JSON.stringify(native));
assert.deepEqual(wasm, native);
assert.equal(native.result.checkpoint_roundtrip, true);
assert.equal(native.result.continued.tick, 260);
assert.notDeepEqual(native.result.presentation, native.result.continued_presentation);
// Burst mode: 256 + 256 accepted 20 ticks apart, a third clipped to nothing, and each
// burst retires exactly at its lifetime (120 ticks); the mid-burst save continues the same.
const burst = native.result.burst;
assert.deepEqual(burst.emitted, [256, 256, 0]);
assert.deepEqual(burst.live_counts, [
  [2, 512],
  [2, 512],
  [1, 256],
  [0, 0],
  [0, 0],
]);
const savedState =
  burst.saved.scene.entities['dd100000-0000-4000-8000-000000000001'].components[
    'engine.gpu_particle_state@1'
  ];
assert.equal(savedState.bursts.length, 2);
assert.equal(savedState.next_serial, 2);
const report = {
  ok: true,
  comparison:
    'Complete native/Wasm GPU particle presentation, GPU input updates, saved checkpoint and uninterrupted/restored continuation',
  checkpoint_roundtrip: true,
  burst_emitted: burst.emitted,
  burst_live_counts: burst.live_counts,
  state_hash: native.result.continued.state_hash,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/gpu_particles-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/gpu_particles-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/gpu_particles-conformance.json'),
  JSON.stringify(report, null, 2) + '\n',
);
console.log(JSON.stringify(report, null, 2));
