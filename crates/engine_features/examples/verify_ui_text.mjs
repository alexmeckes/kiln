// Exact shared text metrics, rich runs, grid/intrinsic layout and read-only state.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'ui_text'],
    true,
  ),
);
assert.equal(native.ok, true, JSON.stringify(native));
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'ui_text',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
const destination = resolve(root, 'target/ui-text-node');
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/ui_text.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  destination,
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(require(resolve(destination, 'ui_text.js')).run_ui_text());
assert.deepEqual(wasm, native, 'Complete native/Wasm text, layout and checkpoint differ');
const output = resolve(root, 'target/ui-text-conformance');
mkdirSync(output, { recursive: true });
writeFileSync(resolve(output, 'native.json'), JSON.stringify(native, null, 2) + '\n');
writeFileSync(resolve(output, 'wasm.json'), JSON.stringify(wasm, null, 2) + '\n');
const report = {
  passed: true,
  font: native.result.font,
  layout_cases: native.result.layouts.length,
  measurement_cases: native.result.measurements.length,
  unchanged_state: true,
  comparison: 'Complete parsed reports and checkpoint; no browser/font painting claim',
};
writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
