// Exact pure resolution, generated scene and checkpoint agreement on both targets.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
    timeout: 600_000,
    maxBuffer: 32 * 1024 * 1024,
  });
const example = 'prefab_composition_demo';
const native = JSON.parse(
  run('cargo', ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', example], true),
);
assert.equal(native.ok, true, native.error);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  example,
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  `target/wasm32-unknown-unknown/release/examples/${example}.wasm`,
  '--target',
  'nodejs',
  '--out-dir',
  'target/prefab-composition-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, `target/prefab-composition-node/${example}.js`),
  ).run_prefab_composition_demo(),
);
assert.deepEqual(wasm, native);
for (const value of Object.values(native.result.cases)) {
  assert.equal(value.checkpoint_roundtrip, true);
  assert.deepEqual(value.continued, value.restored);
  assert.equal(value.resolved.dependencies.length, 3);
  assert.equal(
    Object.values(value.scene.entities).filter(
      (entity) => entity.components['engine.prefab_instance@1'],
    ).length,
    1,
  );
  assert.equal(
    Object.values(value.scene.entities).filter((entity) => entity.components['engine.sequence@1'])
      .length,
    2,
  );
}
const result = {
  ok: true,
  comparison:
    'entire native/Wasm source closure, resolution, nested identities, typed bindings, provenance, scenes, sequence references, particle cues and checkpoint continuation',
  cases: ['2d', '3d'],
  checkpoint_roundtrip: true,
};
writeFileSync(resolve(root, 'target/prefab-composition-native.json'), JSON.stringify(native));
writeFileSync(resolve(root, 'target/prefab-composition-wasm.json'), JSON.stringify(wasm));
writeFileSync(
  resolve(root, 'target/prefab-composition-conformance.json'),
  JSON.stringify(result, null, 2) + '\n',
);
console.log(JSON.stringify(result, null, 2));
