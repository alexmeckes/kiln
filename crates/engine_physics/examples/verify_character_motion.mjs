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
    maxBuffer: 64 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const native = JSON.parse(
  run(
    'cargo',
    ['run', '--locked', '--quiet', '-p', 'engine_physics', '--example', 'character_motion_demo'],
    true,
  ),
);
assert.equal(native.ok, true);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_physics',
  '--example',
  'character_motion_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/character_motion_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/character-motion-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/character-motion-node/character_motion_demo.js'),
  ).run_character_motion_demo(),
);
assert.deepEqual(wasm, native);
const result = {
  ok: true,
  comparison:
    'Entire parsed result with no omitted fields or tolerances: catalogs, 14 complete snapshots, serialized physics checkpoints and JSON checkpoint continuation for root and rotated/scaled-parent capsules. Covers collision blocking/sliding, world-meter requests, yaw, jump/gravity and absent-request hold.',
  root: {
    snapshots: native.result.root.frames.length,
    tick: native.result.root.frames.at(-1).tick,
    state_hash: native.result.root.frames.at(-1).state_hash,
    checkpoint_roundtrip: native.result.root.checkpoint_roundtrip,
  },
  parented: {
    snapshots: native.result.parented.frames.length,
    tick: native.result.parented.frames.at(-1).tick,
    state_hash: native.result.parented.frames.at(-1).state_hash,
    checkpoint_roundtrip: native.result.parented.checkpoint_roundtrip,
  },
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/character-motion-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
