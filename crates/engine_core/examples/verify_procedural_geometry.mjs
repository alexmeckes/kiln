// Compare complete geometry declarations, composed presentation, checkpoints and continuation.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { mkdirSync, writeFileSync } from 'node:fs';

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
    ['run', '--locked', '--quiet', '-p', 'engine_core', '--example', 'procedural_geometry'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_core',
  '--example',
  'procedural_geometry',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/procedural_geometry.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/procedural_geometry-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/procedural_geometry-node/procedural_geometry.js'),
  ).run_procedural_geometry(),
);
assert.equal(native.ok, true, JSON.stringify(native));
assert.deepEqual(wasm, native);
assert.equal(native.result.checkpoint_roundtrip, true);
assert.equal(native.result.continued.tick, 10);
assert.notDeepEqual(native.result.presentation, native.result.continued_presentation);
const nativeResolution = JSON.parse(
  run(resolve(root, 'target/debug/examples/procedural_geometry'), ['--resolution'], true),
);
const wasmResolution = JSON.parse(
  require(
    resolve(root, 'target/procedural_geometry-node/procedural_geometry.js'),
  ).run_resolution_continuation(),
);
assert.equal(nativeResolution.ok, true, JSON.stringify(nativeResolution));
assert.deepEqual(wasmResolution, nativeResolution);
assert.equal(nativeResolution.result.length, 6);
for (const result of nativeResolution.result) {
  assert.equal(result.checkpoint_roundtrip, true);
  assert.equal(result.continued.tick, 10);
  assert.ok(result.presentation.some((entity) => entity.render_pipeline?.resolution));
}
const nativeUnlit = JSON.parse(
  run(resolve(root, 'target/debug/examples/procedural_geometry'), ['--unlit'], true),
);
const wasmUnlit = JSON.parse(
  require(
    resolve(root, 'target/procedural_geometry-node/procedural_geometry.js'),
  ).run_unlit_continuation(),
);
assert.equal(nativeUnlit.ok, true, JSON.stringify(nativeUnlit));
assert.deepEqual(wasmUnlit, nativeUnlit);
assert.equal(nativeUnlit.result.length, 4);
for (const result of nativeUnlit.result) {
  assert.equal(result.checkpoint_roundtrip, true);
  assert.equal(result.continued.tick, 10);
}
const nativeToon = JSON.parse(
  run(resolve(root, 'target/debug/examples/procedural_geometry'), ['--toon'], true),
);
const wasmToon = JSON.parse(
  require(
    resolve(root, 'target/procedural_geometry-node/procedural_geometry.js'),
  ).run_toon_continuation(),
);
assert.equal(nativeToon.ok, true, JSON.stringify(nativeToon));
assert.deepEqual(wasmToon, nativeToon);
assert.equal(nativeToon.result.length, 3);
for (const result of nativeToon.result) {
  assert.equal(result.checkpoint_roundtrip, true);
  assert.equal(result.continued.tick, 10);
  assert.ok(result.presentation.some((entity) => entity.material_features?.toon));
}
const nativeOutline = JSON.parse(
  run(resolve(root, 'target/debug/examples/procedural_geometry'), ['--outline'], true),
);
const wasmOutline = JSON.parse(
  require(
    resolve(root, 'target/procedural_geometry-node/procedural_geometry.js'),
  ).run_outline_continuation(),
);
assert.equal(nativeOutline.ok, true, JSON.stringify(nativeOutline));
assert.deepEqual(wasmOutline, nativeOutline);
assert.equal(nativeOutline.result.length, 3);
for (const result of nativeOutline.result) {
  assert.equal(result.checkpoint_roundtrip, true);
  assert.equal(result.continued.tick, 10);
  assert.ok(result.presentation.some((entity) => entity.material_features?.outline));
}
const nativePost = JSON.parse(
  run(resolve(root, 'target/debug/examples/procedural_geometry'), ['--post'], true),
);
const wasmPost = JSON.parse(
  require(
    resolve(root, 'target/procedural_geometry-node/procedural_geometry.js'),
  ).run_post_continuation(),
);
assert.equal(nativePost.ok, true, JSON.stringify(nativePost));
assert.deepEqual(wasmPost, nativePost);
assert.equal(nativePost.result.length, 4);
for (const [index, result] of nativePost.result.entries()) {
  assert.equal(result.checkpoint_roundtrip, true);
  assert.equal(result.continued.tick, 10);
  const pipeline = result.continued_presentation.find((e) => e.render_pipeline).render_pipeline;
  assert.equal(pipeline.post.effects.length, index + 1);
}
writeFileSync(resolve(root, 'target/post-effects-native.json'), JSON.stringify(nativePost));
writeFileSync(resolve(root, 'target/post-effects-wasm.json'), JSON.stringify(wasmPost));
const report = {
  ok: true,
  comparison:
    'Complete native/Wasm procedural geometry presentation, geometry updates, saved checkpoint and uninterrupted/restored continuation',
  checkpoint_roundtrip: true,
  post_effect_continuation_cases: nativePost.result.length,
  outline_continuation_cases: nativeOutline.result.length,
  toon_continuation_cases: nativeToon.result.length,
  resolution_continuation_cases: nativeResolution.result.length,
  shading_tone_continuation_cases: nativeUnlit.result.length,
  state_hash: native.result.continued.state_hash,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/procedural_geometry-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/procedural_geometry-wasm.json'), JSON.stringify(wasm));
writeFileSync(resolve(root, 'target/resolution-native.json'), JSON.stringify(nativeResolution));
writeFileSync(resolve(root, 'target/resolution-wasm.json'), JSON.stringify(wasmResolution));
writeFileSync(resolve(root, 'target/outline-native.json'), JSON.stringify(nativeOutline));
writeFileSync(resolve(root, 'target/outline-wasm.json'), JSON.stringify(wasmOutline));
writeFileSync(resolve(root, 'target/toon-native.json'), JSON.stringify(nativeToon));
writeFileSync(resolve(root, 'target/toon-wasm.json'), JSON.stringify(wasmToon));
writeFileSync(resolve(root, 'target/unlit-native.json'), JSON.stringify(nativeUnlit));
writeFileSync(resolve(root, 'target/unlit-wasm.json'), JSON.stringify(wasmUnlit));
writeFileSync(
  resolve(root, 'target/procedural_geometry-conformance.json'),
  JSON.stringify(report, null, 2) + '\n',
);
console.log(JSON.stringify(report, null, 2));
