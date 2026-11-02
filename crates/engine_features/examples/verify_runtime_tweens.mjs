// Complete native/Wasm comparisons. Uses the workspace target; temporary bindings
// are removed after the comparison. Never creates a project or compiler cache.
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { mkdtempSync, rmSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import assert from 'node:assert/strict';
import { isDeepStrictEqual } from 'node:util';
const root = fileURLToPath(new URL('../../../', import.meta.url));
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
    timeout: 600_000,
    maxBuffer: 32 * 1024 * 1024,
  });
const native = JSON.parse(
  run(
    'cargo',
    [
      'run',
      '--locked',
      '-j2',
      '--quiet',
      '-p',
      'engine_features',
      '--example',
      'runtime_tweens_demo',
    ],
    true,
  ),
);
assert.equal(native.ok, true, native.error);
run('cargo', [
  'build',
  '--locked',
  '-j2',
  '-p',
  'engine_features',
  '--example',
  'runtime_tweens_demo',
  '--target',
  'wasm32-unknown-unknown',
  '--release',
]);
const bindings = mkdtempSync(resolve(tmpdir(), 'runtime-tweens-'));
try {
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    'target/wasm32-unknown-unknown/release/examples/runtime_tweens_demo.wasm',
    '--target',
    'nodejs',
    '--out-dir',
    bindings,
  ]);
  const wasm = JSON.parse(
    createRequire(import.meta.url)(
      resolve(bindings, 'runtime_tweens_demo.js'),
    ).run_runtime_tweens_demo(),
  );
  assert.ok(
    isDeepStrictEqual(wasm, native),
    'Complete native/Wasm results differ; rebuild both from the same source/catalog',
  );
  const easingBits = JSON.parse(
    readFileSync(resolve(root, 'test-assets/ui/easing-bits.json'), 'utf8'),
  );
  assert.deepEqual(
    native.result.easing_bits,
    easingBits,
    'Committed immutable k/64 easing bits changed',
  );
  assert.equal(native.result.overshoot_checkpoint_roundtrip, true);
  assert.equal(native.result.checkpoint_roundtrip, true);
  assert.equal(native.result.completed_and_released, true);
  console.log(
    JSON.stringify({
      ok: true,
      frames: native.result.frames.length,
      spring_frames: native.result.spring_frames.length,
      golden_easing_samples: 4 * 65,
      overshoot_checkpoint_roundtrip: true,
      complete_native_wasm_match: true,
      checkpoint_roundtrip: true,
      completed_and_released: true,
    }),
  );
} finally {
  rmSync(bindings, { recursive: true, force: true });
}
