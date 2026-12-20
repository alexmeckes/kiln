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
assert.equal(
  process.argv.length,
  3,
  'Usage: node scripts/check-navigation-budgeted.mjs NEW_OUTPUT',
);
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Budgeted physical 3D planning: exact native/Wasm snapshots, solver checkpoints, per-scene admission/completion caps, cancellation, owner replacement, pause/inactivity and save continuation. Shared SDK caches; no game, GPU or frame-rate claim.',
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
  'crates/engine_features/src/navigation.rs',
  'crates/engine_features/src/navigation_query.rs',
  'crates/engine_features/src/navigation_job.rs',
  'crates/engine_features/src/navigation_job_validation.rs',
  'crates/engine_features/examples/support/navigation_job_fixture.rs',
  'crates/engine_physics/src/lib.rs',
  'crates/engine_physics/src/character_motion.rs',
  'crates/engine_physics/src/navigation.rs',
  'crates/engine_physics/src/navigation_runtime.rs',
  'crates/engine_physics/src/navigation_budgeted.rs',
  'crates/engine_physics/examples/navigation_budgeted.rs',
  'crates/engine_physics/examples/support/navigation_budgeted.rs',
  'scripts/check-navigation-budgeted.mjs',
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
    ['engine_physics', 'navigation_budgeted', 'run_navigation_budgeted'],
  ]) {
    const common = ['build', '--release', '--locked', '-j2', '-p', crate, '--example', name];
    run('cargo', common);
    const nativeBinary = resolve(root, `target/release/examples/${name}`);
    const nativeText = run(nativeBinary, [], true);
    const native = JSON.parse(nativeText);
    assert.equal(native.passed ?? native.ok, true, JSON.stringify(native));
    writeFileSync(resolve(output, `${name}-native.json.gz`), gzipSync(nativeText));
    run('cargo', [...common, '--target', 'wasm32-unknown-unknown']);
    const wasmBinary = resolve(root, `target/wasm32-unknown-unknown/release/examples/${name}.wasm`);
    // Bound the Wasm invocation as well as compilation; don't block the verifier
    // indefinitely if a runtime search or continuation regresses.
    const wasmText = withNodeBindingsSync(
      run,
      wasmBinary,
      (modulePath) =>
        run(
          process.execPath,
          [
            '-e',
            'process.stdout.write(require(process.argv[1])[process.argv[2]]())',
            modulePath,
            entry,
          ],
          true,
        ),
      bindgen,
    );
    const wasm = JSON.parse(wasmText);
    writeFileSync(resolve(output, `${name}-wasm.json.gz`), gzipSync(wasmText));
    assert.equal(native.result.passed, true);
    assert.equal(native.result.trials.length, 8);
    report.trials = native.result.trials.map(({ kind, tape, max_admissions, max_completions }) => ({
      kind,
      boundaries: tape.length,
      max_admissions,
      max_completions,
    }));
    assert.ok(
      isDeepStrictEqual(wasm, native),
      `${name}: complete native/Wasm observations differ; inspect the compressed reports`,
    );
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
  throw error;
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
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
