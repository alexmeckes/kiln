// Run from any directory: node crates/engine_features/examples/verify_sequence.mjs
// Compare complete deterministic sequence state, controls, ordered cues and isolated preview.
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
    ['run', '--locked', '-j2', '--quiet', '-p', 'engine_features', '--example', 'sequence_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-j2',
  '-p',
  'engine_features',
  '--example',
  'sequence_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/sequence_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/sequence-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/sequence-node/sequence_demo.js')).run_sequence_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
assert.equal(native.result.checkpoint_roundtrip, true);
assert.equal(native.result.trails.checkpoint_roundtrip, true);
assert.equal(native.result.trails.all_five_controls, true);
assert.equal(native.result.trails.frames.length, 77);
const custom = native.result.frames.map(
  (frame) =>
    frame.scene.entities['e2000000-0000-4000-8000-000000000002'].components['fixture.intensity@1'],
);
assert(
  custom.every((component) => component.note === 'Preserved independently of the animated amount'),
);
assert.equal(custom[0].amount, 0.25);
assert(custom[6].amount > custom[0].amount);
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result including typed target catalog, snapshots, checkpoints, parallel tracks, ordered cues, loop, pause, seek, weighted blending, sections, skip, all five trail controls, source-bound histories and isolated preview',
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  frames: native.result.frames.length,
  custom_typed_target: true,
  sequence_trails: {
    frames: native.result.trails.frames.length,
    all_five_controls: true,
    saved_pending_entry: native.result.trails.pending_entry.exact,
    saved_paused: native.result.trails.paused.exact,
    saved_draining: native.result.trails.draining.exact,
    saved_section_entry: native.result.trails.section_entry.exact,
    saved_preview: native.result.trails.preview_saved.exact,
  },
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/sequence-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/sequence-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/sequence-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
