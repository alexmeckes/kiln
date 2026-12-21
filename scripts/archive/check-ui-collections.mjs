// No builds or new game caches: compare the matching fixture factory on both targets.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';
import { loadNodeBindings } from './node-fixture-bindings.mjs';
import { argumentsMap } from './performance-browser.mjs';
import { collectionProofHash } from './ui-collection-proof.mjs';
import { snapshotWriter } from './verification-snapshots.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const args = process.argv.slice(2);
const output = resolve(
  args[0] && !args[0].startsWith('--') ? args.shift() : 'test-results/ui-collections',
);
const options = argumentsMap(args);
for (const key of options.keys()) assert.equal(key, 'gzip-snapshots', `Unknown option --${key}`);
const snapshots = snapshotWriter(options);
mkdirSync(output, { recursive: false });
const hash = (path) =>
  createHash('sha256')
    .update(readFileSync(resolve(root, path)))
    .digest('hex');
const report = {
  passed: false,
  snapshot_storage: snapshots.stats,
  started_at: new Date().toISOString(),
  identities: Object.fromEntries(
    [
      'target/debug/examples/ui_collections',
      'target/wasm32-unknown-unknown/release/examples/ui_collections.wasm',
      'examples/ui.scene.json',
      'crates/engine_runtime/examples/ui_collections.rs',
      'crates/engine_features/src/ui_collection.rs',
      'crates/engine_features/src/ui_collection_events.rs',
      'crates/engine_features/src/ui_widgets.rs',
      'crates/engine_features/src/ui_visual.rs',
      'crates/engine_runtime/examples/support/ui_collection_buttons.rs',
      'crates/engine_features/src/ui_drag.rs',
      'crates/engine_features/src/ui_collection_touch.rs',
      'crates/engine_features/src/ui_collection_presentation.rs',
      'crates/engine_runtime/examples/support/ui_collection_presentation.rs',
      'crates/engine_runtime/examples/support/ui_collection_touch.rs',
      'crates/engine_features/src/ui_drop.rs',
      'crates/engine_features/src/ui_drag_feedback.rs',
      'crates/engine_runtime/examples/support/ui_collection_destinations.rs',
      'crates/engine_runtime/examples/support/ui_collection_drag.rs',
    ].map((path) => [path, hash(path)]),
  ),
};
try {
  let start = performance.now();
  const native = JSON.parse(
    execFileSync(resolve(root, 'target/debug/examples/ui_collections'), [], {
      cwd: root,
      encoding: 'utf8',
      timeout: 120000,
      maxBuffer: 32 * 1024 * 1024,
    }),
  );
  report.native_ms = performance.now() - start;
  assert.equal(native.passed, true);
  snapshots.write(resolve(output, 'native.json'), native);
  report.proof_sha256 = collectionProofHash(JSON.stringify(native));
  const bindings = loadNodeBindings(
    execFileSync,
    resolve(root, 'target/wasm32-unknown-unknown/release/examples/ui_collections.wasm'),
    resolve(root, '.tools/bin/wasm-bindgen'),
  );
  report.bindings_removed = true;
  start = performance.now();
  const wasm = JSON.parse(bindings.collection_trial());
  report.wasm_ms = performance.now() - start;
  assert.deepEqual(wasm, native, 'Complete fixture result and saved checkpoints must match');
  snapshots.write(resolve(output, 'wasm.json'), wasm);
  report.cases = native.cases.map((c) => c.name);
  report.scope = native.scope;
  report.passed = true;
} catch (error) {
  report.failure = String(error.stack || error);
  process.exitCode = 1;
} finally {
  report.finished_at = new Date().toISOString();
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify(report));
