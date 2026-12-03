// Run from any directory: node crates/engine_features/examples/verify_features.mjs
// Exercises reusable animation, audio transport, UI bindings and logical input controls through actual native and Wasm builds.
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
    maxBuffer: 16 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const native = JSON.parse(
  run(
    'cargo',
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'feature_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'feature_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/feature_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/features-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/features-node/feature_demo.js')).run_feature_demo(),
);
assert.equal(native.ok, true, native.error);
assert.equal(native.result.focused.checkpoint_roundtrip, true);
assert.deepEqual(wasm, native);
const result = {
  ok: true,
  comparison:
    'entire parsed native and Wasm result, including catalog, scene, resources, presentation and checkpoint roundtrip',
  tick: native.result.snapshot.tick,
  state_hash: native.result.snapshot.state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  focused: {
    state_hash: native.result.focused.snapshot.state_hash,
    checkpoint_roundtrip: native.result.focused.checkpoint_roundtrip,
    systems: native.result.focused.catalog.systems.map((system) => system.name),
  },
  systems: native.result.catalog.systems.map((system) => system.name),
  actions: native.result.catalog.actions,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/features-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
