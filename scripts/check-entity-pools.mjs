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
assert.equal(process.argv.length, 3, 'Usage: node scripts/check-entity-pools.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Exact native dev/Node-Wasm release pooled prefab reuse, 2D/3D physics reset, stale scoped work cancellation and JSON-restored continuation. Shared SDK targets; no game or device claim. Separate native allocation counts do not establish frame-time improvement.',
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
  run('python3', ['scripts/clean-test-artifacts.py', '--check']);
  const bindgen = process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen');
  const expected = readFileSync(resolve(root, 'Cargo.lock'), 'utf8').match(
    /name = "wasm-bindgen"\nversion = "([^"]+)"/,
  )[1];
  assert.equal(run(bindgen, ['--version'], true).trim(), `wasm-bindgen ${expected}`);
  const name = 'entity_pools';
  const common = ['--locked', '-p', 'engine_runtime', '--example', name];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json.gz'), gzipSync(nativeText));
  const native = JSON.parse(nativeText);
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.passed, true);
  assert.equal(native.result.tape.length, 11);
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
  const actual = JSON.parse(binding.run_entity_pools());
  writeFileSync(resolve(output, 'wasm.json.gz'), gzipSync(JSON.stringify(actual)));
  assert.deepEqual(
    actual,
    native,
    'Every complete pooled lifecycle/physics snapshot and checkpoint must match native/Wasm',
  );
  report.native_trace = 'native.json.gz';
  report.wasm_trace = 'wasm.json.gz';
  report.assertions = native.result.assertions;
  const work = JSON.parse(
    run(
      'cargo',
      ['run', '--quiet', '--locked', '-p', 'engine_runtime', '--example', 'entity_pool_work'],
      true,
    ),
  );
  assert.equal(work.passed, true);
  writeFileSync(resolve(output, 'work.json'), JSON.stringify(work, null, 2));
  report.work = 'work.json';
  report.boundaries = native.result.tape.length;
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, `target/debug/examples/${name}`)))
    .digest('hex');
  report.wasm_sha256 = createHash('sha256').update(readFileSync(wasm)).digest('hex');
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  // This proof owns no project target. Keep the SDK cache; the helper explicitly
  // records that no disposable project exists rather than cleaning the repository.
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
