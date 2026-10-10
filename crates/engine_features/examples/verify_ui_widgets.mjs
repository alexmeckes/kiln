// Exact typed UI edit input, validation, localization and checkpoint continuation.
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
    ['run', '--locked', '--quiet', '-p', 'engine_features', '--example', 'ui_widgets'],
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
  'ui_widgets',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
const destination = resolve(root, 'target/ui-widgets-node');
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/ui_widgets.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  destination,
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(require(resolve(destination, 'ui_widgets.js')).run_ui_widgets());
assert.deepEqual(wasm, native, 'Complete native/Wasm text, layout and checkpoint differ');
const output = resolve(root, 'target/ui-widgets-conformance');
mkdirSync(output, { recursive: true });
writeFileSync(resolve(output, 'native.json'), JSON.stringify(native, null, 2) + '\n');
writeFileSync(resolve(output, 'wasm.json'), JSON.stringify(wasm, null, 2) + '\n');
const report = {
  passed: true,
  cases: native.result.reports.length,
  comparison:
    'Complete native/Wasm checkpoints, typed values, rejected edits, locale reports, and restored continuation',
};
writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
