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
    maxBuffer: 16 * 1024 * 1024,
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
assert.equal(native.result.finite.length, 2);
assert.equal(native.result.shapes.length, 2);
for (const shaped of native.result.shapes) assert.deepEqual(shaped.restored, shaped.restarted);
assert.ok(native.result.controls.preview_continued);
assert.ok(native.result.controls.pending_seek);
for (const finite of native.result.finite) assert.deepEqual(finite.restored, finite.restarted);
assert.equal(native.result.continued.tick, 260);
assert.notDeepEqual(native.result.presentation, native.result.continued_presentation);
const report = {
  ok: true,
  comparison:
    'Complete native/Wasm GPU particle presentation, GPU input updates, saved checkpoint and uninterrupted/restored continuation',
  checkpoint_roundtrip: true,
  behavior_sequence_controls: true,
  shaped_local_world_continuation: true,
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
