// Complete native/Wasm equality for animation-driven collision and saved history.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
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
      '--quiet',
      '-p',
      'engine_physics',
      '--example',
      'root_motion_character_demo',
    ],
    true,
  ),
);
assert.equal(native.ok, true, JSON.stringify(native.error));
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_physics',
  '--example',
  'root_motion_character_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/root_motion_character_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/root-motion-character-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/root-motion-character-node/root_motion_character_demo.js'),
  ).run_root_motion_character_demo(),
);
assert.deepEqual(wasm, native);
const result = {
  ok: true,
  comparison:
    'Entire parsed result without field removal or numeric tolerance: catalog, complete snapshots, final checkpoint including physics backend, historical pre-turn basis, root outputs, physics receipts, and every saved continuation state hash',
  complete_result_sha256: createHash('sha256').update(JSON.stringify(native)).digest('hex'),
  snapshots: native.result.frames.length,
  tick: native.result.frames.at(-1).tick,
  state_hash: native.result.frames.at(-1).state_hash,
  continuations: Object.fromEntries(
    Object.entries(native.result.continuations).map(([name, value]) => [
      name,
      {
        ticks: value.ticks,
        complete_states_and_checkpoints_equal: value.complete_states_and_checkpoints_equal,
      },
    ]),
  ),
  checks: native.result.checks,
  controller: {
    snapshots: native.result.controller.frames.length,
    complete_continuation_ticks: native.result.controller.continuation.length,
    final_checkpoint_compared: true,
    checks: native.result.controller.checks,
  },
  systems: native.result.catalog.systems.map((system) => system.name),
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/root-motion-character-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
