// Exact native/Wasm comparison of static Navigation2D source, clearance, routes and saves.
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
    timeout: 900_000,
    maxBuffer: 32 * 1024 * 1024,
  });
const native = JSON.parse(
  run(
    'cargo',
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'navigation2d_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'navigation2d_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/navigation2d_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/navigation2d-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/navigation2d-node/navigation2d_demo.js')).run_navigation2d_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
assert.equal(native.result.route_limit.status, 'route_limit');
for (const key of ['query_read_only', 'checkpoint_roundtrip', 'zero_delta_preserved']) {
  assert.equal(native.result[key], true);
}
const result = {
  ok: true,
  comparison:
    'entire native/Wasm static grid/frame, clearance eligibility, weighted routes and rejection statuses, original endpoints, source/policy hashes, shared schemas, catalogs, snapshots/checkpoint and exact continuation',
  statuses: native.result.routes.map((route) => route.status),
  checkpoint_roundtrip: true,
  query_read_only: true,
  zero_delta_preserved: true,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/navigation2d-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/navigation2d-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/navigation2d-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
