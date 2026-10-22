// Shared SDK native dev + release Node-Wasm; no game or private target/cache.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { mkdirSync, readFileSync, statfsSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
const root = fileURLToPath(new URL('../', import.meta.url));
assert.equal(process.argv.length, 3, 'Usage: node scripts/check-atomic-read-guards.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Exact every-boundary native dev/Node-Wasm release atomic resource/component read guards and reusable timed-gate composition, with complete JSON-restored continuation. Full original traces; complete checkpoint/snapshot hashes and selected full states for sustained reuse. Shared SDK targets; no game, device or performance claim.',
};
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
    env: { ...process.env, CARGO_BUILD_JOBS: '2', CARGO_TARGET_DIR: resolve(root, 'target') },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  const name = 'atomic_read_guards';
  const common = ['--locked', '-p', 'engine_core', '--example', name];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json.gz'), gzipSync(nativeText));
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.passed, true);
  assert.equal(native.result.trials.length, 8);
  for (const trial of native.result.trials) assert.equal(trial.samples.length, 6);
  const gate = native.result.timed_gate;
  assert.equal(gate.passed, true);
  assert.equal(gate.open_gameplay_boundaries, 6);
  assert.equal(gate.timer_delay_ticks, 5);
  assert.deepEqual(
    gate.trials.map((t) => t.kind),
    [
      'pause_halfway_held_and_exact_close',
      'refresh_active_timer',
      'refresh_at_old_expiry',
      'destroy_switch_active_timer',
      'destroy_switch_queued_close',
      'queued_close_gate_incarnation_reuse',
    ],
  );
  for (const trial of gate.trials) assert(trial.samples.length >= 10);
  assert.deepEqual(
    gate.edge_trials.map((t) => t.kind),
    ['refresh_after_old_close_publication', 'held_resume_requires_release'],
  );
  for (const trial of gate.edge_trials) assert(trial.samples.length >= 10);
  assert.deepEqual(
    gate.stress.map((t) => t.kind),
    ['repeated_refresh', 'completed_cycles'],
  );
  for (const [index, trial] of gate.stress.entries()) {
    assert.equal(trial.passed, true);
    assert.equal(trial.activations, 300);
    assert.equal(trial.scopes_retired, 300);
    assert.equal(trial.timers_retired, 300);
    assert.equal(trial.command_receipts_acknowledged, index === 0 ? 1 : 300);
    assert.equal(trial.history_entries, 8);
    assert.equal(trial.boundary_hashes.length, index === 0 ? 905 : 2101);
    assert(trial.selected_full_states.length >= 8);
    for (const boundary of trial.boundary_hashes) {
      assert.equal(typeof boundary.label, 'string');
      for (const hash of [boundary.checkpoint_hash, boundary.snapshot_hash]) {
        assert.equal(typeof hash, 'string');
        assert(/^[0-9a-f]{64}$/.test(hash), 'Expected complete-state SHA-256');
      }
    }
  }
  report.timed_gate = {
    assertions: gate.assertions,
    full_trace_boundaries: [...gate.trials, ...gate.edge_trials].reduce(
      (sum, t) => sum + t.samples.length,
      0,
    ),
    stress: gate.stress.map(({ boundary_hashes, selected_full_states, ...summary }) => ({
      ...summary,
      complete_state_boundaries: boundary_hashes.length,
      selected_full_states: selected_full_states.length,
    })),
  };
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const wasm = resolve(root, `target/wasm32-unknown-unknown/release/examples/${name}.wasm`);
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    wasm,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  writeFileSync(resolve(output, 'pkg/package.json'), '{"type":"commonjs"}\n');
  const binding = createRequire(import.meta.url)(resolve(output, `pkg/${name}.js`));
  const actual = JSON.parse(binding.run_atomic_read_guards());
  writeFileSync(resolve(output, 'wasm.json.gz'), gzipSync(JSON.stringify(actual)));
  assert.deepEqual(
    actual,
    native,
    'Every complete atomic-read-guard snapshot/checkpoint, receipt and typed delivery must match native/Wasm',
  );
  // This is an actual checkpoint object inside the transport envelope, not a
  // JSON-encoded string being wrapped/stringified a second time.
  const pendingText = binding.pending_transport_checkpoint();
  const pending = JSON.parse(pendingText);
  assert(
    pending.checkpoint && pending.command && pending.reader,
    'Expected a pending checkpoint envelope',
  );
  assert.equal(typeof pending.checkpoint.checksum, 'string');
  assert(
    /"translation":\[1\.0,-0\.0,0\.0\]/.test(pendingText),
    'Negative control must contain integral float and signed-zero source numbers',
  );
  const normalizedText = JSON.stringify(pending);
  const normalized = JSON.parse(normalizedText);
  assert(
    /"translation":\[1,0,0\]/.test(normalizedText),
    'JavaScript must normalize the actual checkpoint numeric representation',
  );
  assert(!/"translation":\[1\.0,-0\.0,0\.0\]/.test(normalizedText));
  assert.equal(
    normalized.checkpoint.checksum,
    pending.checkpoint.checksum,
    'Transport must preserve the original checksum without repinning',
  );
  const transport = JSON.parse(binding.resume_transport_checkpoint(normalizedText));
  writeFileSync(
    resolve(output, 'browser-transport.json.gz'),
    gzipSync(
      JSON.stringify({
        pending_text: pendingText,
        normalized_text: normalizedText,
        result: transport,
      }),
    ),
  );
  assert.equal(transport.ok, true, JSON.stringify(transport));
  assert.equal(transport.result.passed, true);
  assert.deepEqual(
    transport.result,
    native.result.transport_expected,
    'Actual JavaScript stringify/parse checkpoint continuation must equal native expected complete states',
  );
  report.browser_transport_trace = 'browser-transport.json.gz';
  report.browser_transport = {
    passed: true,
    original_checksum_preserved: true,
    integral_float_and_signed_zero_representation_changed: true,
    continuation_boundaries: transport.result.samples.length,
  };
  report.native_trace = 'native.json.gz';
  report.wasm_trace = 'wasm.json.gz';
  report.assertions = native.result.assertions;
  report.metrics = native.result.metrics;
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, `target/debug/examples/${name}`)))
    .digest('hex');
  report.wasm_sha256 = createHash('sha256').update(readFileSync(wasm)).digest('hex');
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
