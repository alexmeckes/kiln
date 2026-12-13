// Compare complete lighting declarations, composed presentation, checkpoints and continuation.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { mkdirSync, writeFileSync } from 'node:fs';
import { loadNodeBindings } from '../../../scripts/node-fixture-bindings.mjs';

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
    ['run', '--locked', '--quiet', '-p', 'engine_core', '--example', 'lighting2d'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_core',
  '--example',
  'lighting2d',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
const binary = 'target/wasm32-unknown-unknown/release/examples/lighting2d.wasm';
const wasm = JSON.parse(loadNodeBindings(run, binary).run_lighting2d());
assert.equal(native.ok, true, JSON.stringify(native));
assert.deepEqual(wasm, native);
assert.equal(native.result.checkpoint_roundtrip, true);
assert.equal(native.result.continued.tick, 10);
const report = {
  ok: true,
  comparison:
    'Complete native/Wasm composed lighting presentation, world polygon, saved checkpoint and uninterrupted/restored continuation',
  checkpoint_roundtrip: true,
  state_hash: native.result.continued.state_hash,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/lighting2d-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/lighting2d-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/lighting2d-conformance.json'),
  JSON.stringify(report, null, 2) + '\n',
);
console.log(JSON.stringify(report, null, 2));
