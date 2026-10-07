// Complete native/Wasm output comparison, including extracted and consumed motion.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const native = JSON.parse(
  run(
    'cargo',
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'root_motion_demo'],
    true,
  ),
);
assert.equal(native.ok, true);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'root_motion_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/root_motion_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/root-motion-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/root-motion-node/root_motion_demo.js')).run_root_motion_demo(),
);
assert.deepEqual(wasm, native);
const result = {
  ok: true,
  comparison:
    'Entire parsed result, without field removal or numeric tolerance: translation and yaw catalogs/complete snapshots, per-leaf clocks, sampled parameters, body-frame delta/yaw, stripped visual pose, consumed transforms/ticks, pause/seek/restart and checkpoint continuation',
  tick: native.result.frames.at(-1).tick,
  state_hash: native.result.frames.at(-1).state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  yaw: {
    snapshots: native.result.yaw.frames.length,
    tick: native.result.yaw.frames.at(-1).tick,
    state_hash: native.result.yaw.frames.at(-1).state_hash,
    checkpoint_roundtrip: native.result.yaw.checkpoint_roundtrip,
  },
  systems: native.result.catalog.systems.map((system) => system.name),
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/root-motion-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
