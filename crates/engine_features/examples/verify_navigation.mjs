// Run from any directory: node crates/engine_features/examples/verify_navigation.mjs
// Exercises generated static navigation, bounded deterministic queries and exact restore through native and Wasm.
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'navigation_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'navigation_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/navigation_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/navigation-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/navigation-node/navigation_demo.js')).run_navigation_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
assert.equal(native.result.query_read_only, true);
assert.equal(native.result.checkpoint_roundtrip, true);
const result = {
  ok: true,
  comparison:
    'entire parsed native/Wasm result: generated obstacle/ramp surfaces, stable IDs and source hashes, all query outcomes, complete catalog/snapshots/checkpoint and exact continuation',
  regions: Object.keys(native.result.preparation.mesh.regions).length,
  portals: Object.keys(native.result.preparation.mesh.portals).length,
  statuses: native.result.routes.map((route) => route.status),
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/navigation-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/navigation-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/navigation-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
