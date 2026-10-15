// Run from any directory: node crates/engine_features/examples/verify_interaction_patterns.mjs
// Compare the game-owned hold interaction, UI binding and JSON save continuation.
// Headless kernel evidence; does not exercise browser rendering or device storage.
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'interaction_patterns'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'interaction_patterns',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/interaction_patterns.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/interaction-patterns-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/interaction-patterns-node/interaction_patterns.js'),
  ).run_interaction_patterns(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
for (const check of [
  'partial_save_continuation',
  'completed_save_continuation',
  'restart_latch_continuation',
]) {
  assert.equal(native.result[check], true, check);
}
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result: snapshots, JSON checkpoints, pause, neutral resume, once-only completion, HUD text, restart latch and leaving range',
  scope:
    'headless fixed-tick simulation and resolved UI text; no browser rendering or device storage',
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/interaction-patterns-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/interaction-patterns-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/interaction-patterns-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
