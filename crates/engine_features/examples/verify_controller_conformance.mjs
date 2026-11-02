// Independent native/Wasm proof over the complete controller fixture result.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const native = JSON.parse(
  run(
    'cargo',
    [
      'run',
      '--locked',
      '--quiet',
      '-p',
      'engine_features',
      '--example',
      'controller_conformance_demo',
    ],
    true,
  ),
);
assert.equal(native.ok, true, native.error);
run('cargo', [
  'build',
  '--locked',
  '-p',
  'engine_features',
  '--example',
  'controller_conformance_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/controller_conformance_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  'target/controller-conformance-node',
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(
  require(
    resolve(root, 'target/controller-conformance-node/controller_conformance_demo.js'),
  ).run_controller_conformance(),
);
assert.deepEqual(wasm, native);
const payload = JSON.stringify(native) + '\n';
const report = {
  ok: true,
  comparison:
    'Entire native/Wasm result without field removal or numeric tolerance: catalogs, every complete snapshot, all checkpoints and immediate plus every-tick restored continuations.',
  scope:
    'Independent unequal-duration synchronized gait, explicit zero-weight event source, interrupted frozen-pose and live-source fades, UI mask/view layout and save restoration, root motion, IK, paused edits, sample, seek, phase handoff, one-shot hold and multi-sample yaw in the interval-start body frame.',
  live_fades: {
    snapshots: native.result.live_fades.frames.length,
    exact_continuation: native.result.live_fades.exact_continuation,
  },
  ui_surfaces: {
    reports: native.result.ui_surfaces.reports.length,
    exact_restore: native.result.ui_surfaces.exact_restore,
  },
  snapshot_count: native.result.frames.length,
  final_tick: native.result.frames.at(-1).tick,
  final_state_hash: native.result.frames.at(-1).state_hash,
  continuations: native.result.continuations,
  curved_yaw: {
    snapshot_count: native.result.curved_yaw.frames.length,
    checkpoints: native.result.curved_yaw.checkpoints.map(([tick]) => tick),
    checkpoint_roundtrip: native.result.curved_yaw.checkpoint_roundtrip,
    final_state_hash: native.result.curved_yaw.frames.at(-1).state_hash,
  },
  native_result_sha256: createHash('sha256').update(payload).digest('hex'),
};
mkdirSync(resolve(root, 'target'), { recursive: true });
writeFileSync(resolve(root, 'target/controller-conformance-native.json'), payload);
writeFileSync(
  resolve(root, 'target/controller-conformance-wasm.json'),
  JSON.stringify(wasm) + '\n',
);
writeFileSync(
  resolve(root, 'target/controller-conformance.json'),
  JSON.stringify(report, null, 2) + '\n',
);
console.log(JSON.stringify(report, null, 2));
