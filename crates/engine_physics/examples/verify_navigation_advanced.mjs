// Exact engine-only native/Wasm traversal, crowd and checkpoint contract.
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
      'navigation_advanced',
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
  'navigation_advanced',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/navigation_advanced.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/navigation-advanced-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/navigation-advanced-node/navigation_advanced.js'),
  ).run_navigation_advanced(),
);
assert.equal(wasm.ok, true, wasm.error);
const out = resolve(root, 'target/navigation-advanced-conformance');
mkdirSync(out, { recursive: true });
writeFileSync(resolve(out, 'native.json'), JSON.stringify(native));
writeFileSync(resolve(out, 'wasm.json'), JSON.stringify(wasm));
assert.deepEqual(wasm, native);
const report = {
  ok: true,
  comparison:
    'Entire output, no omissions or tolerances: Directed jump/drop physical traversal, full phase observations, complete snapshots/solver checkpoints and midair restored continuation, deterministic crowd avoidance and restored crossing, explicit moving obstacle closure/replanning and bounded triangle preparation.',
  snapshots:
    native.result.jump.frames.length +
    native.result.drop.frames.length +
    native.result.crowd.frames.length +
    native.result.obstacles.frames.length,
  midair_checkpoint: native.result.jump.midair_checkpoint && native.result.drop.midair_checkpoint,
  final_state_hash: native.result.drop.frames.at(-1).state_hash,
};
writeFileSync(resolve(out, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
