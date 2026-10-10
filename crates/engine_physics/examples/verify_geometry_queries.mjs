// Exact engine-only native/Wasm geometry and checkpoint contract.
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
    maxBuffer: 64 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const native = JSON.parse(
  run(
    'cargo',
    [
      'run',
      '--locked',
      '-j',
      '3',
      '--quiet',
      '-p',
      'engine_physics',
      '--example',
      'geometry_queries',
      '--release',
    ],
    true,
  ),
);
assert.equal(native.ok, true, native.error);
run('cargo', [
  'build',
  '--locked',
  '-j',
  '3',
  '-p',
  'engine_physics',
  '--example',
  'geometry_queries',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/geometry_queries.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/geometry3d-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/geometry3d-node/geometry_queries.js')).run_geometry_queries(),
);
assert.equal(wasm.ok, true, wasm.error);
const out = resolve(root, 'target/geometry3d-conformance');
mkdirSync(out, { recursive: true });
writeFileSync(resolve(out, 'native.json'), JSON.stringify(native));
writeFileSync(resolve(out, 'wasm.json'), JSON.stringify(wasm));
assert.deepEqual(wasm, native);
const report = {
  ok: true,
  comparison:
    'Entire output, no omissions or tolerances: four convex casts, stable UUID filtering/ties, world witnesses, initial overlap, bounded overlaps, compound empty space, dynamic hull/compound contacts, complete snapshots and solver checkpoints, 100 exact restored ticks.',
  snapshots: native.result.frames.length,
  continuation_ticks: native.result.continuation_ticks,
  final_state_hash: native.result.frames.at(-1).state_hash,
};
writeFileSync(resolve(out, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
