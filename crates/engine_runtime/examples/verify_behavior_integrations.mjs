// Exact default-runtime native/Wasm comparison, including solver checkpoints.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadNodeBindings } from '../../../scripts/node-fixture-bindings.mjs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const output = resolve(root, 'target/behavior-integrations-conformance');
mkdirSync(output, { recursive: true });
function run(program, args, capture = false) {
  return execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 900_000,
    maxBuffer: 128 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}
const common = ['--locked', '-p', 'engine_runtime', '--example', 'behavior_integrations'];
const nativeText = run('cargo', ['run', '--quiet', ...common], true);
writeFileSync(resolve(output, 'native.json'), nativeText);
const native = JSON.parse(nativeText);
assert.equal(native.ok, true, JSON.stringify(native));
run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
const wasm = 'target/wasm32-unknown-unknown/release/examples/behavior_integrations.wasm';
const bindgen = process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen');
const wasmText = loadNodeBindings(run, wasm, bindgen).run_behavior_integrations();
writeFileSync(resolve(output, 'wasm.json'), wasmText);
assert.deepEqual(
  JSON.parse(wasmText),
  native,
  'Complete behavior integration native/Wasm results must match exactly',
);
const report = {
  passed: true,
  scope:
    'Exact default-runtime catalogs, snapshots and solver checkpoints: authored navigation arrival, parented following, physical blockage, unreachable goals, cancellation and pending-request save continuation; deduplicated 2D/3D sensor/contact frames, independent observers, enter/held/exit and exact save continuation; sprite/plain-rig/controller markers and completion independent of diagnostic-history overflow.',
  result_sha256: createHash('sha256').update(JSON.stringify(native)).digest('hex'),
  interactions: {
    three_dimensional: native.result.interaction3d.cases.length,
    two_dimensional: native.result.interaction2d.cases.length,
  },
  movement: Object.fromEntries(
    Object.entries(native.result.movement).map(([name, value]) => [
      name,
      {
        status: value.outcome.status,
        request_revision: value.outcome.revision,
        restored_ticks: value.restored.frames.length + value.pending_restore.frames.length,
      },
    ]),
  ),
};
writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
