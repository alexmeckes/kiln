// Shared SDK caches; exact query reports, complete saves and bounded work.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, statfsSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
import { withNodeBindingsSync } from './node-fixture-bindings.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
assert.equal(process.argv.length, 3, 'Usage: node scripts/check-navigation-scaling.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'CPU 3D mesh validation and routing at 16/64/256/512 regions, baseline route identity, native/Wasm equality, saved-bake reconstruction and physical navigation save continuation. No GPU, device, crowd-throughput or frame-rate claim.',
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
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  run('python3', ['scripts/clean-test-artifacts.py', '--check']);
  const bindgen = process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen');
  const version = readFileSync(resolve(root, 'Cargo.lock'), 'utf8').match(
    /name = "wasm-bindgen"\nversion = "([^"]+)"/,
  )[1];
  assert.equal(run(bindgen, ['--version'], true).trim(), `wasm-bindgen ${version}`);
  const baseline = JSON.parse(
    readFileSync(resolve(root, 'scripts/fixtures/navigation-scaling-baseline.json'), 'utf8'),
  );
  report.examples = [];
  for (const [crate, name, entry] of [
    ['engine_features', 'navigation_scaling', 'run_navigation_scaling'],
    ['engine_features', 'navigation_demo', 'run_navigation_demo'],
    ['engine_physics', 'navigation_advanced', 'run_navigation_advanced'],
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
    if (name === 'navigation_scaling') {
      assert.equal(native.cases.length, baseline.cases.length);
      report.work = native.cases.map((actual, index) => {
        const expected = baseline.cases[index];
        assert.equal(actual.regions, expected.regions);
        assert.equal(actual.portals, expected.portals);
        assert.equal(
          sha256(JSON.stringify(actual.routes)),
          expected.routes_sha256,
          'Complete route reports must retain the original search decisions and budgets',
        );
        const measurement = actual.measurement;
        assert.deepEqual(
          measurement.mesh_validation,
          { allocation_calls: 0, requested_bytes: 0 },
          'Checking an admitted mesh should not allocate a temporary bake or diagnostic paths',
        );
        assert(measurement.allocation_calls < expected.allocation_calls);
        assert(measurement.requested_bytes < expected.requested_bytes);
        delete actual.measurement; // Wall clock and native allocator are not simulation state.
        return { regions: actual.regions, baseline: expected, candidate: measurement };
      });
    }
    assert.deepEqual(wasm, native, `${name}: every non-measurement field must match`);
    report.examples.push({
      name,
      native_sha256: sha256(readFileSync(nativeBinary)),
      wasm_sha256: sha256(readFileSync(wasmBinary)),
    });
  }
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
