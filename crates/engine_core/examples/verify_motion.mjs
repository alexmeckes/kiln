// Run from any directory: node crates/engine_core/examples/verify_motion.mjs
// Exercises an independent Rust plugin through actual native and Wasm builds.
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
    ['run', '--locked', '--quiet', '-p', 'engine_core', '--example', 'motion_plugin'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_core',
  '--example',
  'motion_plugin',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/motion_plugin.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/motion-plugin-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/motion-plugin-node/motion_plugin.js')).run_motion_demo(120),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
assert.equal(native.result.watched_checkpoint_equal, true);
assert.equal(native.result.watched.length, 3);
assert.equal(native.result.watched[0][0].system, 'z_motion.integrate');
assert.equal(native.result.watched[0][0].watched.changes[0].selector_index, 0);
assert.equal(native.result.watched[0][1].system, 'a_motion.measure');
assert.equal(native.result.watched[0][1].watched.changes[0].selector_index, 1);
const benchmark = JSON.parse(
  run(resolve(root, 'target/debug/examples/motion_plugin'), ['--watch-benchmark'], true),
);
const result = {
  ok: true,
  comparison:
    'entire parsed native and Wasm result, including complete checkpoints, selected per-system traces, catalog, scene, resources, presentation and checkpoint roundtrip',
  tick: native.result.snapshot.tick,
  state_hash: native.result.snapshot.state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  systems: native.result.catalog.systems.map((system) => system.name),
  actions: native.result.catalog.actions,
  watched_checkpoint_equal: native.result.watched_checkpoint_equal,
  watched_ticks: native.result.watched.length,
  watched: native.result.watched,
  benchmark,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/motion-plugin-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
