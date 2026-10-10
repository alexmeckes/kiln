// Full native/Wasm equality, including history, clocks, projection and checkpoints.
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'trails_demo'],
    true,
  ),
);
assert.equal(native.ok, true, native.error);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'trails_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/trails_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/trails-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/trails-node/trails_demo.js')).run_trails_demo(),
);
assert.deepEqual(wasm, native);
assert.equal(native.result.checkpoint_roundtrip, true);
assert.equal(native.result.observation_read_only, true);
assert.equal(native.result.cases.length, 2);
assert.equal(native.result.browser_fixture.sequence.all_five_controls, true);
assert.equal(native.result.browser_fixture.sequence.checkpoint_roundtrip, true);
const report = {
  ok: true,
  comparison:
    'Entire native/Wasm snapshots, checkpoints, world/local history, clock accounting, controls, trims, projection, isolated motion preview, typed sequence trail cues and saved continuation',
  preview_points: native.result.browser_fixture.preview.state.points.length,
  preview_strips: native.result.browser_fixture.preview.strips.length,
  sequence_frames: native.result.browser_fixture.sequence.frames.length,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
for (const [name, value] of [
  ['native', native],
  ['wasm', wasm],
  ['conformance', report],
]) {
  writeFileSync(resolve(root, `target/trails-${name}.json`), JSON.stringify(value, null, 2) + '\n');
}
console.log(JSON.stringify(report, null, 2));
