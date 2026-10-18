// Engine-only network protocol proof. Reuses SDK native + release-Wasm caches;
// no disposable game project or target copy. Reports include exact solver saves.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/network-acceptance');
const crate = 'engine_runtime';
const privateView = process.argv[3] === '--view';
const lag = process.argv[3] === '--lag';
const world = process.argv[3] === '--world';
const pages = process.argv[3] === '--pages';
const example = pages
  ? 'network_pages'
  : world
    ? 'network_world'
    : lag
      ? 'network_lag'
      : privateView
        ? 'network_view'
        : 'network_fixture';
mkdirSync(output, { recursive: false });
function run(program, args, capture = false) {
  return execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}
const report = { passed: false };
try {
  run('python3', [
    '-c',
    'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3, "At least 12 GiB free required"',
  ]);
  const common = ['--locked', '-p', crate, '--example', example];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const binary = `target/wasm32-unknown-unknown/release/examples/${example}.wasm`;
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    binary,
    '--target',
    'nodejs',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  const require = createRequire(import.meta.url);
  const wasmText = require(resolve(output, `pkg/${example}.js`))[
    pages
      ? 'run_network_pages'
      : world
        ? 'run_network_world'
        : lag
          ? 'run_network_lag'
          : privateView
            ? 'run_network_view'
            : 'run_network_fixture'
  ]();
  writeFileSync(resolve(output, 'wasm.json'), wasmText);
  const wasm = JSON.parse(wasmText);
  assert.deepEqual(wasm, native, 'Exact authoritative replication and client reconciliation');

  report.wasm_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, binary)))
    .digest('hex');
  report.cases = pages
    ? ['active_and_prepared_terrain_admission_readiness_and_saved_continuation']
    : world
      ? ['prepared_views_peer_barrier_world_travel_save_continuation']
      : lag
        ? ['historical_hit_current_miss_no_live_rewind']
        : privateView
          ? ['private_fields_interest_entry_exit_owned_input_continuation']
          : ['loss_reorder_duplicates_ownership_reconnect_continuation'];
  report.crate = crate;
  report.scope = pages
    ? 'Exact native/Wasm guarded network terrain pages, zero-time admission, generated presentation, travel readiness and saved solver continuation.'
    : world
      ? 'Exact native/Wasm prepared private views, peer readiness, authoritative world travel and save continuation. No transport or GPU claim.'
      : lag
        ? 'Exact native/Wasm historical hits, current misses and unchanged live authority. No transport or GPU claim.'
        : privateView
          ? 'Exact native/Wasm private projections, owned inputs, interest entry/exit and server checkpoint continuation. No transport or GPU claim.'
          : 'Exact native/Wasm authoritative sessions, lost/reordered/duplicate inputs, reconciliation, ownership and reconnect generations. No transport or GPU claim.';
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
