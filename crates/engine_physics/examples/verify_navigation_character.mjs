// Compare complete results, including every restored state and solver checkpoint.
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
    timeout: 600000,
    maxBuffer: 128 * 1024 * 1024,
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
      'navigation_character_demo',
    ],
    true,
  ),
);
assert.equal(native.ok, true, JSON.stringify(native));
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_physics',
  '--example',
  'navigation_character_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/navigation_character_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/navigation-character-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/navigation-character-node/navigation_character_demo.js'),
  ).run_navigation_character_demo(),
);
assert.deepEqual(wasm, native);
const json = JSON.stringify(native);
const summary = {
  ok: true,
  comparison:
    'Complete parsed native/Wasm result, no omitted fields or tolerances. Root/rotated-scaled-parent detours, physical blocked retry and disconnected destination; every tick of mid-route and pending-goal save continuations includes complete state and solver checkpoint.',
  result_sha256: createHash('sha256').update(json).digest('hex'),
  cases: Object.fromEntries(
    Object.entries(native.result).map(([name, value]) => [
      name,
      {
        snapshots: value.frames.length,
        final_tick: value.frames.at(-1).tick,
        state_hash: value.frames.at(-1).state_hash,
        restored_ticks:
          value.mid_route_restore.states.length + value.pending_goal_restore.states.length,
      },
    ]),
  ),
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/navigation-character-native.json'), json + '\n');
writeFileSync(resolve(root, 'target/navigation-character-wasm.json'), JSON.stringify(wasm) + '\n');
writeFileSync(
  resolve(root, 'target/navigation-character-conformance.json'),
  JSON.stringify(summary, null, 2) + '\n',
);
console.log(JSON.stringify(summary, null, 2));
