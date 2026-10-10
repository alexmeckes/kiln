// Builds pinned CPU compiler examples and compares complete results exactly.
// Writes target/material-program-conformance.json; no authored writes or GPU claim.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../', import.meta.url));
function run(program, args, capture = false) {
  return execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}
const native = JSON.parse(
  run(
    'cargo',
    [
      'run',
      '--locked',
      '--quiet',
      '-j3',
      '-p',
      'engine_assets',
      '--example',
      'inspect_material_program',
    ],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-j3',
  '-p',
  'engine_assets',
  '--example',
  'inspect_material_program',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/inspect_material_program.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/material-program-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/material-program-node/inspect_material_program.js'),
  ).inspect_material_programs(),
);
assert.equal(native.identity.ok, true);
assert.equal(native.textured.ok, true);
for (const name of ['unicode_error', 'loop_error', 'fanout_error', 'duplicate_error']) {
  assert.equal(native[name].ok, false, name);
}
assert.deepEqual(wasm, native, 'Complete native/Wasm material compiler results differ');
const report = {
  ok: true,
  comparison:
    'Exact complete generated WGSL, bindings, cost stats, typed parameter packing, dependencies and source-relative diagnostics; CPU WGSL/GLSL ES300 compilation, no GPU device evidence',
  cases: Object.keys(native),
  data: native,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/material-program-conformance.json'),
  JSON.stringify(report, null, 2) + '\n',
);
console.log(
  JSON.stringify({ ok: true, comparison: report.comparison, cases: report.cases }, null, 2),
);
