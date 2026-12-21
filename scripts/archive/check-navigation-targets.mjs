// Shared SDK caches; exact query reports, complete saves and bounded work.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, statfsSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
import { isDeepStrictEqual } from 'node:util';
import { withNodeBindingsSync } from './node-fixture-bindings.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
assert.equal(process.argv.length, 3, 'Usage: node scripts/check-navigation-targets.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Lifetime-owned moving targets through two doors and back: bounded updates, holding hysteresis, cancellation, pause, replacement, all three planners, smoothing and cold saves. Exact native/Wasm checkpoint boundaries. Shared SDK caches; no game or device claim.',
};
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 128 * 1024 * 1024,
    env: { ...process.env, CARGO_BUILD_JOBS: '2', CARGO_TARGET_DIR: resolve(root, 'target') },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const sha256 = (data) => createHash('sha256').update(data).digest('hex');
const sources = [
  'Cargo.lock',
  'crates/engine_physics/src/lib.rs',
  'crates/engine_physics/src/behavior_navigation.rs',
  'crates/engine_physics/src/character_motion.rs',
  'crates/engine_physics/src/navigation.rs',
  'crates/engine_physics/src/navigation_runtime.rs',
  'crates/engine_physics/src/navigation_avoidance.rs',
  'crates/engine_physics/examples/navigation_targets.rs',
  'crates/engine_physics/examples/support/navigation_passage_fixture.rs',
  'crates/engine_physics/examples/support/navigation_route_passage_fixture.rs',
  'crates/engine_physics/examples/support/navigation_target_fixture.rs',
  'crates/engine_physics/src/navigation_targets.rs',
  'crates/engine_physics/src/navigation_target_runtime.rs',
  'crates/engine_physics/src/navigation_target_validation.rs',
  'crates/engine_physics/tests/navigation_targets.rs',
  'crates/engine_physics/src/navigation_passages.rs',
  'crates/engine_physics/src/navigation_passage_routes.rs',
  'crates/engine_physics/src/navigation_passage_route_runtime.rs',
  'crates/engine_physics/examples/support/navigation_congestion.rs',
  'crates/engine_physics/src/navigation_passage_controls.rs',
  'crates/engine_physics/src/navigation_passage_runtime.rs',
  'crates/engine_core/src/reservations.rs',
  'crates/engine_core/src/scopes.rs',
  'crates/engine_physics/examples/support/navigation_demo.rs',
  'scripts/check-navigation-targets.mjs',
  'scripts/node-fixture-bindings.mjs',
];
const sourceHashes = () =>
  Object.fromEntries(sources.map((path) => [path, sha256(readFileSync(resolve(root, path)))]));
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  run('python3', ['scripts/clean-test-artifacts.py', '--check']);
  const bindgen = process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen');
  const version = readFileSync(resolve(root, 'Cargo.lock'), 'utf8').match(
    /name = "wasm-bindgen"\nversion = "([^"]+)"/,
  )[1];
  assert.equal(run(bindgen, ['--version'], true).trim(), `wasm-bindgen ${version}`);
  report.source_sha256 = sourceHashes();
  report.examples = [];
  for (const [crate, name, entry] of [
    ['engine_physics', 'navigation_targets', 'run_navigation_targets'],
  ]) {
    const common = ['build', '--release', '--locked', '-j2', '-p', crate, '--example', name];
    run('cargo', common);
    const nativeBinary = resolve(root, `target/release/examples/${name}`);
    run('cargo', [...common, '--target', 'wasm32-unknown-unknown']);
    const wasmBinary = resolve(root, `target/wasm32-unknown-unknown/release/examples/${name}.wasm`);
    // Compare one complete case at a time: bound peak memory without dropping
    // any snapshots or solver checkpoints from exact parity or retained evidence.
    report.trials = [];
    function compareTrials(modulePath) {
      for (const kind of ['moving', 'budgeted', 'shared', 'smoothing', 'cancel', 'pause']) {
        const nativeText = run(nativeBinary, [kind], true);
        const native = JSON.parse(nativeText);
        assert.equal(native.ok, true, native.error);
        writeFileSync(resolve(output, `${name}-${kind}-native.json.gz`), gzipSync(nativeText));
        const wasmText = run(
          process.execPath,
          [
            '-e',
            'process.stdout.write(require(process.argv[1])[process.argv[2]](process.argv[3]))',
            modulePath,
            entry,
            kind,
          ],
          true,
        );
        const wasm = JSON.parse(wasmText);
        writeFileSync(resolve(output, `${name}-${kind}-wasm.json.gz`), gzipSync(wasmText));
        assert.equal(native.result.passed, true);
        assert.ok(
          isDeepStrictEqual(wasm, native),
          `${name}/${kind}: complete native/Wasm observations differ; inspect compressed reports`,
        );
        assert.equal(native.result.kind, kind);
        assert(native.result.tape.length > 10 && native.result.tape.length <= 3200);
        const saves = native.result.saves || native.result.saved_ticks;
        assert(saves.length >= 3);
        assert(native.result.target_updates <= 100);
        assert(native.result.plans <= 512);
        assert(native.result.ticket_samples >= 10);
        assert.equal(native.result.observation.request, 1);
        if (kind !== 'cancel') {
          assert.equal(native.result.completed_passages, 4);
          assert.equal(native.result.holding_samples, 40);
          assert.equal(native.result.observation.phase, 'lost');
        } else assert.equal(native.result.observation.phase, 'cancelled');
        report.trials.push({
          kind,
          boundaries: native.result.tape.length,
          saves,
          plans: native.result.plans,
          target_updates: native.result.target_updates,
          holding_samples: native.result.holding_samples,
          ticket_samples: native.result.ticket_samples,
          completed_passages: native.result.completed_passages,
          observation: native.result.observation,
        });
      }
    }
    withNodeBindingsSync(run, wasmBinary, compareTrials, bindgen);
    report.examples.push({
      name,
      native_sha256: sha256(readFileSync(nativeBinary)),
      wasm_sha256: sha256(readFileSync(wasmBinary)),
    });
  }
  assert.deepEqual(sourceHashes(), report.source_sha256, 'Proof sources changed during the run');
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  // Child-process errors can embed huge partial JSON buffers. Keep only the
  // bounded diagnostic above in the console and report.
  process.exitCode = 1;
} finally {
  report.cleanup = JSON.parse(
    run(
      'python3',
      [
        '-c',
        'import sys,json;sys.path.insert(0,"scripts");from build_storage import finish_proof;print(json.dumps(finish_proof(sys.argv[1])))',
        output,
      ],
      true,
    ),
  );
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
