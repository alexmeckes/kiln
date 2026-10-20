// Complete native/Wasm crowd saves, including sampled neighbors and solver state.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../../../', import.meta.url));
const output = resolve(root, 'target/navigation-crowd-conformance');
mkdirSync(output, { recursive: true });
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600000,
    maxBuffer: 128 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const common = ['--locked', '-p', 'engine_physics', '--example', 'navigation_crowd'];
const native = JSON.parse(run('cargo', ['run', '--quiet', ...common], true));
assert.equal(native.ok, true, native.error);
run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/navigation_crowd.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  resolve(output, 'pkg'),
]);
const require = createRequire(import.meta.url);
const wasm = JSON.parse(require(resolve(output, 'pkg/navigation_crowd.js')).run_navigation_crowd());
assert.deepEqual(wasm, native, 'Complete crowd/solver checkpoints and save continuation');
assert.deepEqual(
  native.result.cases.map((c) => c.agents),
  [100, 128],
);
assert.equal(native.result.over_capacity_rejected, true);
for (const [name, result] of [
  ['native', native],
  ['wasm', wasm],
]) {
  writeFileSync(resolve(output, `${name}.json`), JSON.stringify(result));
}
const report = {
  passed: true,
  result_sha256: createHash('sha256').update(JSON.stringify(native)).digest('hex'),
  cases: native.result.cases.map((c) => ({
    agents: c.agents,
    tick: c.checkpoint.tick,
    checkpoint: c.checkpoint.checksum,
  })),
  scope:
    '100/128 physical navigation agents with avoidance; all move, exact JSON save continuation, 129-agent rejection; complete native/Wasm checkpoints. No GPU or frame-rate claim.',
};
writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
console.log(JSON.stringify(report, null, 2));
