// Exact complete-data import comparison; no browser/GPU is required here.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
run('cargo', ['build', '--locked', '-j3', '-p', 'engine_assets', '--example', 'inspect_character']);
run('cargo', [
  'build',
  '--locked',
  '-j3',
  '-p',
  'engine_assets',
  '--example',
  'inspect_character',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/inspect_character.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/character-parser-node',
]);
const require = createRequire(import.meta.url);
const wasm = require(resolve(root, 'target/character-parser-node/inspect_character.js'));
const reports = [];
for (const name of ['Fox', 'CesiumMan']) {
  const file = resolve(root, `test-assets/characters/${name}/${name}.glb`);
  const native = JSON.parse(
    run(resolve(root, 'target/debug/examples/inspect_character'), [file], true),
  );
  const actual = JSON.parse(wasm.inspect_character(readFileSync(file)));
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.deepEqual(actual, native, `${name}: complete parsed native/Wasm asset differs`);
  reports.push({ name, ...actual });
}
const nativeCubic = JSON.parse(
  run(resolve(root, 'target/debug/examples/inspect_character'), ['--cubic-fixture'], true),
);
const wasmCubic = JSON.parse(wasm.inspect_cubic_fixture());
assert.equal(nativeCubic.ok, true);
assert.deepEqual(wasmCubic, nativeCubic, 'CUBICSPLINE complete parsed data differs');
reports.push({ name: 'CUBICSPLINE fixture', ...wasmCubic });
const nativeMorph = JSON.parse(
  run(resolve(root, 'target/debug/examples/inspect_character'), ['--morph-fixture'], true),
);
const wasmMorph = JSON.parse(wasm.inspect_morph_fixture());
assert.equal(nativeMorph.ok, true, JSON.stringify(nativeMorph));
assert.deepEqual(
  wasmMorph,
  nativeMorph,
  'Morph import, sampled weights and deformed vertices differ',
);
const result = { ok: true, assets: reports, morphs: wasmMorph };
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/character-parser-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(
  JSON.stringify(
    {
      ok: true,
      morph_interpolations: wasmMorph.results.map(({ interpolation }) => interpolation),
      assets: reports.map(({ name, asset_sha256, inspection }) => ({
        name,
        asset_sha256,
        inspection,
      })),
    },
    null,
    2,
  ),
);
