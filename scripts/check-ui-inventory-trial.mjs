// No builds or new game caches: compare the matching fixture factory on both targets.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/ui-inventory-trial');
mkdirSync(output, { recursive: false });
const hash = (path) =>
  createHash('sha256')
    .update(readFileSync(resolve(root, path)))
    .digest('hex');
const report = {
  passed: false,
  started_at: new Date().toISOString(),
  identities: Object.fromEntries(
    [
      'target/debug/examples/ui_inventory_trial',
      'target/wasm32-unknown-unknown/release/examples/ui_inventory_trial.wasm',
      'examples/ui-drag.scene.json',
      'crates/engine_runtime/examples/ui_inventory_trial.rs',
      'crates/engine_runtime/examples/support/inventory_trial.rs',
      'crates/engine_runtime/examples/support/inventory_collection_trial.rs',
      'crates/engine_features/src/ui_popup.rs',
      'crates/engine_features/src/ui_collection.rs',
      'crates/engine_features/src/ui_drag.rs',
      'crates/engine_features/src/ui_drop.rs',
    ].map((path) => [path, hash(path)]),
  ),
};
try {
  let start = performance.now();
  const native = JSON.parse(
    execFileSync(resolve(root, 'target/debug/examples/ui_inventory_trial'), [], {
      cwd: root,
      encoding: 'utf8',
      timeout: 30000,
      maxBuffer: 32 * 1024 * 1024,
    }),
  );
  report.native_ms = performance.now() - start;
  assert.equal(native.passed, true);
  writeFileSync(resolve(output, 'native.json'), JSON.stringify(native, null, 2) + '\n');
  execFileSync(resolve(root, '.tools/bin/wasm-bindgen'), [
    resolve(root, 'target/wasm32-unknown-unknown/release/examples/ui_inventory_trial.wasm'),
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  writeFileSync(resolve(output, 'pkg/package.json'), '{"type":"commonjs"}\n');
  const bindings = createRequire(import.meta.url)(resolve(output, 'pkg/ui_inventory_trial.js'));
  start = performance.now();
  const wasm = JSON.parse(bindings.inventory_trial());
  report.wasm_ms = performance.now() - start;
  assert.deepEqual(wasm, native, 'Complete fixture result and saved checkpoints must match');
  writeFileSync(resolve(output, 'wasm.json'), JSON.stringify(wasm, null, 2) + '\n');
  report.cases = native.cases.map((c) => c.name);
  report.popup_cases = native.popup_cases.map((c) => c.name);
  report.browser_phases = native.browser_popups.phases.map((p) => p.name);
  report.scope = native.scope;
  report.passed = true;
} catch (error) {
  report.failure = String(error.stack || error);
  process.exitCode = 1;
} finally {
  try {
    rmSync(resolve(output, 'pkg'), { recursive: true, force: true });
    report.bindings_removed = true;
  } catch (error) {
    report.cleanup_failure = String(error);
    report.passed = false;
    process.exitCode = 1;
  }
  report.finished_at = new Date().toISOString();
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify(report));
