// Run from any directory: node crates/engine_features/examples/verify_behavior.mjs
// Compare typed capabilities, deterministic 2D/3D state and saved continuation.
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'behavior_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'behavior_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/behavior_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/behavior-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/behavior-node/behavior_demo.js')).run_behavior_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
assert.equal(native.result.invalid_graph_rejected, true);
assert(native.result.dimensions.every((dimension) => dimension.checkpoint_roundtrip));
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result including typed capability catalog, 2D/3D snapshots, queued signals, parameter changes, timers, input edges and paused save continuation',
  checkpoint_roundtrip: true,
  dimensions: native.result.dimensions.length,
  invalid_graph_rejected: native.result.invalid_graph_rejected,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/behavior-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/behavior-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/behavior-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
