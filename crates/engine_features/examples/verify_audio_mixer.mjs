// Run from any directory: node crates/engine_features/examples/verify_audio_mixer.mjs
// Compare complete deterministic mixer state, admission receipts, music transport and preview.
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'audio_mixer_demo'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'audio_mixer_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/audio_mixer_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/audio_mixer-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/audio_mixer-node/audio_mixer_demo.js')).run_audio_mixer_demo(),
);
assert.equal(native.ok, true);
assert.deepEqual(wasm, native);
assert.equal(native.result.observation_read_only, true);
assert.equal(native.result.checkpoint_roundtrip, true);
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result including catalog, complete snapshots and checkpoints, seeded variants, bounded admission, priority stealing, cooldowns, bus/duck fades, quantized music transitions, pause/resume and isolated preview',
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  observation_read_only: native.result.observation_read_only,
  frames: native.result.frames.length,
  preview_voices: native.result.preview.mix.voices.length,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/audio_mixer-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/audio_mixer-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/audio_mixer-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
