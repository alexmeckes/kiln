// Existing UI/audio fixtures, exact CPU native/Wasm parity, bounded shared cache.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, statfsSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const tweens = process.argv.length === 4 && process.argv[3] === '--tweens';
const audio = process.argv.length === 4 && process.argv[3] === '--audio';
const example = audio ? 'audio_mixer_demo' : 'ui_input_bundles';
assert(
  process.argv.length === 3 || tweens || audio,
  'Usage: node scripts/check-feature-bundles.mjs NEW_OUTPUT [--tweens|--audio]',
);
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'CPU state/save and layout or audio-mix parity; callback counts, no device, binary-size or frame-time claim',
};
const invoke = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 32 * 1024 * 1024,
    env: { ...process.env, CARGO_BUILD_JOBS: '2', CARGO_TARGET_DIR: resolve(root, 'target') },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
let scratch;
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  invoke('python3', ['scripts/clean-test-artifacts.py', '--check'], true);
  const common = ['--locked', '-p', 'engine_features', '--example', example, '--release'];
  const nativeText = invoke(
    'cargo',
    [
      'run',
      '--quiet',
      ...common,
      ...(audio ? ['--', '--bundles'] : tweens ? ['--', '--tweens'] : []),
    ],
    true,
  );
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.passed, true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  invoke('cargo', ['build', ...common, '--target', 'wasm32-unknown-unknown']);
  scratch = mkdtempSync(resolve(tmpdir(), 'engine-feature-bundles-'));
  invoke(
    process.env.WASM_BINDGEN ||
      resolve(root, `.tools/bin/wasm-bindgen${process.platform === 'win32' ? '.exe' : ''}`),
    [
      resolve(root, `target/wasm32-unknown-unknown/release/examples/${example}.wasm`),
      '--target',
      'nodejs',
      '--out-dir',
      scratch,
    ],
  );
  const wasmText = invoke(
    process.execPath,
    [
      '-e',
      `process.stdout.write(require(process.argv[1]).${audio ? 'run_audio_bundles' : tweens ? 'run_ui_tween_bundles' : 'run_ui_input_bundles'}())`,
      resolve(scratch, `${example}.js`),
    ],
    true,
  );
  assert.deepEqual(JSON.parse(wasmText), native, 'Complete native/Wasm bundle results differ');
  writeFileSync(resolve(output, 'wasm.json'), wasmText);
  const { full, focused, baseline } = native.result;
  for (const variant of [full, focused]) {
    if (audio) {
      assert.equal(variant.frames.length, 19);
      assert.deepEqual(
        variant.frames.slice(-6).map((frame) => frame.label),
        [
          'player pause',
          'resume and stop',
          'source restart',
          'destroy',
          'recreate',
          'finish fades',
        ],
      );
    } else if (tweens) {
      assert.equal(variant.frames.length, 11);
      assert.deepEqual(
        variant.frames.slice(1).map((frame) => frame.label),
        [
          'start',
          'advance',
          'pause',
          'resume',
          'complete',
          'scoped cancellation',
          'replace and cancel',
          'start before destruction',
          'destroy',
          'recreate same UUID',
        ],
      );
    } else {
      assert.equal(variant.samples.length, 17);
      assert.equal(variant.metrics.save_continuation_boundaries, 8);
    }
    assert.equal(variant.metrics.idle_callbacks.length, tweens || audio ? 4 : 8);
    for (const names of variant.metrics.idle_callbacks) {
      assert.equal(names.length, variant.metrics.systems);
      assert.deepEqual(names, variant.metrics.idle_callbacks[0]);
    }
  }
  if (tweens) {
    for (const [variant, label] of [
      [full.metrics, 'features.combined'],
      [focused.metrics, 'features.tweens'],
    ]) {
      assert.equal(variant.idle_restore_validators.length, 4);
      for (const names of variant.idle_restore_validators) {
        assert.deepEqual(names, variant.idle_restore_validators[0]);
        assert.equal(names.filter((name) => name === label).length, 1);
      }
    }
    assert(baseline.idle_restore_validators.every((names) => !names.includes('features.tweens')));
  }
  for (const metric of [
    'components',
    'resources',
    'systems',
    tweens ? 'idle_checkpoint_bytes' : 'initial_checkpoint_bytes',
  ]) {
    assert(focused.metrics[metric] < full.metrics[metric], `Expected smaller focused ${metric}`);
  }
  assert.deepEqual(
    [...focused.metrics.idle_callbacks[0]].sort(),
    (audio
      ? ['audio_fixture.controls', 'features.audio', 'features.audio_mixer']
      : [
          'features.ui',
          'features.ui_drag',
          'features.ui_locale',
          'features.ui_widgets',
          ...(tweens ? ['features.tweens', 'features.tweens.domain.ui'] : []),
        ]
    ).sort(),
  );
  if (tweens) {
    assert.equal(focused.metrics.components, baseline.components);
    assert.equal(focused.metrics.resources, baseline.resources + 1);
    assert.equal(focused.metrics.systems, baseline.systems + 2);
    assert(focused.metrics.idle_checkpoint_bytes > baseline.idle_checkpoint_bytes);
    report.baseline = baseline;
    report.save_continuation_boundaries = 10;
  }
  if (audio) report.save_continuation_boundaries = 18;
  report.metrics = { full: full.metrics, focused: focused.metrics };
  report.state_boundaries_per_variant = (tweens || audio ? full.frames : full.samples).length;
  invoke('python3', ['scripts/clean-test-artifacts.py', '--check'], true);
  report.passed = true;
} catch (error) {
  report.error = String(error);
  throw error;
} finally {
  let cleanupError;
  try {
    if (scratch) rmSync(scratch, { recursive: true, force: true });
  } catch (error) {
    cleanupError = error;
    report.passed = false;
    report.cleanup_error = String(error);
  }
  report.storage = {
    private_build_caches: 0,
    temporary_bindings_removed: scratch !== undefined && cleanupError === undefined,
  };
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
  if (cleanupError) throw cleanupError;
}
console.log(JSON.stringify(report, null, 2));
