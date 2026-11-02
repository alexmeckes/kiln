// Run from any directory: node crates/engine_features/examples/verify_particles.mjs
// Exercises pooled particles, private sampling, shapes, timed bursts, saturation,
// pause, curves, atlases and exact restore through native and Wasm.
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'particles_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'particles_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/particles_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/particles-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/particles-node/particles_demo.js')).run_particles_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
assert.equal(native.result.observation_read_only, true);
assert.equal(native.result.checkpoint_roundtrip, true);
assert.equal(native.result.shaped_schedules.length, 4);
assert.equal(native.result.attached_trails.length, 4);
assert.equal(native.result.collision_trails.length, 2);
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result including catalog, complete snapshots and checkpoints, private sampling, disk/sphere/cone shapes, timed bursts, pooled births, hierarchy motion, pause/stop/play, atlas/curve rendering, saturation and isolated preview',
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  observation_read_only: native.result.observation_read_only,
  live: native.result.particles.length,
  preview_peak_live: native.result.preview.peak_live,
  preview_dropped: native.result.preview.state.dropped,
  collision_trail_cases: native.result.collision_trails.length,
  attached_trail_cases: native.result.attached_trails.length,
  shaped_schedule_cases: native.result.shaped_schedules.length,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/particles-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/particles-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/particles-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
