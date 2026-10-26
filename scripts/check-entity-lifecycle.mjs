// Reuses the SDK Cargo target; no disposable game build or cache copy.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { mkdirSync, readFileSync, writeFileSync, statfsSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
assert(
  process.argv.length === 3 ||
    (process.argv.length === 4 &&
      [
        '--deferred',
        '--time-domains',
        '--core-primitives',
        '--input-contexts',
        '--data-primitives',
        '--hierarchy-spatial',
        '--query-commands',
        '--jobs-volumes',
        '--parallel-jobs',
        '--spatial-overlaps',
        '--swept-triggers',
      ].includes(process.argv[3])),
  'Usage: node scripts/check-entity-lifecycle.mjs NEW_OUTPUT [--deferred|--time-domains|--core-primitives|--input-contexts|--data-primitives|--hierarchy-spatial|--query-commands|--jobs-volumes|--parallel-jobs|--spatial-overlaps|--swept-triggers]',
);
const fixture =
  {
    '--deferred': 'deferred_commands',
    '--time-domains': 'time_domains',
    '--core-primitives': 'core_primitives',
    '--input-contexts': 'input_contexts',
    '--data-primitives': 'data_primitives',
    '--hierarchy-spatial': 'hierarchy_spatial',
    '--query-commands': 'query_commands',
    '--jobs-volumes': 'jobs_volumes',
    '--parallel-jobs': 'parallel_jobs',
    '--spatial-overlaps': 'spatial_overlaps',
    '--swept-triggers': 'swept_triggers',
  }[process.argv[3]] || 'entity_lifecycle';
const output = resolve(process.argv[2]);
const coreFixture = [
  'data_primitives',
  'hierarchy_spatial',
  'query_commands',
  'jobs_volumes',
  'parallel_jobs',
  'spatial_overlaps',
  'swept_triggers',
].includes(fixture);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  fixture,
  scope:
    'Exact native/Node-Wasm complete state, checkpoints and saved continuation. No GPU or browser-device claim.',
};
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    env: { ...process.env, CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS || '2' },
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
  });
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  const common = [
    '--locked',
    '-p',
    coreFixture ? 'engine_core' : 'engine_runtime',
    '--example',
    fixture,
  ];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  const payload = coreFixture ? native.result : native;
  if (coreFixture) assert.equal(native.ok, true);
  assert.equal(payload.passed, true);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const wasm = resolve(root, `target/wasm32-unknown-unknown/release/examples/${fixture}.wasm`);
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    wasm,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  // Keep generated CommonJS bindings independent of the repository's module type.
  writeFileSync(resolve(output, 'pkg/package.json'), '{"type":"commonjs"}\n');
  const binding = createRequire(import.meta.url)(resolve(output, `pkg/${fixture}.js`));
  const actual = JSON.parse(binding[`run_${fixture}`]());
  writeFileSync(resolve(output, 'wasm.json'), JSON.stringify(actual));
  assert.deepEqual(actual, native, 'Complete checkpoints and presentation must agree exactly');
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, `target/debug/examples/${fixture}`)))
    .digest('hex');
  report.wasm_sha256 = createHash('sha256').update(readFileSync(wasm)).digest('hex');
  report.checkpoints = payload.tape.length;
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
