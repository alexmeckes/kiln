// Exact complete-data comparison for explicit local-rest retarget preparation.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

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
    ['run', '--locked', '--quiet', '-p', 'engine_assets', '--example', 'retarget_character'],
    true,
  ),
);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_assets',
  '--example',
  'retarget_character',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/retarget_character.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/retarget-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(resolve(root, 'target/retarget-node/retarget_character.js')).retarget_demo(),
);
for (const policy of ['rest', 'scaled', 'zero_override'])
  assert.ok(native[policy].Ok, JSON.stringify(native[policy]));
assert.deepEqual(wasm, native, 'Complete native/Wasm retarget data differs');
const report = {
  ok: true,
  comparison:
    'Entire native/Wasm result, without field removal or rounding: target-index tracks at every 60Hz tick, nonidentity rest quaternion math, scale ratios, held/scaled/zero translation policies, mapping and diagnostics',
  cases: Object.fromEntries(
    Object.entries(native).map(([name, value]) => [
      name,
      { samples: value.Ok.baked_samples, clips: value.Ok.clips.length },
    ]),
  ),
  data: native,
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(
  resolve(root, 'target/retarget-conformance.json'),
  JSON.stringify(report, null, 2) + '\n',
);
console.log(
  JSON.stringify({ ok: true, comparison: report.comparison, cases: report.cases }, null, 2),
);
