// SDK engine fixtures only: reuse native dev and release Wasm; no game caches.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/audio-complete-acceptance');
mkdirSync(output, { recursive: false });
function run(program, args, capture = false) {
  return execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600000,
    maxBuffer: 64 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}
const report = { passed: false, cases: [] };
try {
  run('python3', [
    '-c',
    'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3, "At least12GiB free required"',
  ]);
  for (const [crate, name, method] of [
    ['engine_features', 'audio_complete', 'run_audio_complete'],
    ['engine_assets', 'audio_codecs', 'run_audio_codecs'],
  ]) {
    const dir = resolve(output, `${crate}-${name}`);
    mkdirSync(dir);
    const common = ['--locked', '-p', crate, '--example', name];
    const nativeText = run('cargo', ['run', '--quiet', ...common], true);
    writeFileSync(resolve(dir, 'native.json'), nativeText);
    const native = JSON.parse(nativeText);
    assert.equal(native.ok, true, JSON.stringify(native));
    run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
    const binary = `target/wasm32-unknown-unknown/release/examples/${name}.wasm`;
    run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
      binary,
      '--target',
      'nodejs',
      '--out-dir',
      resolve(dir, 'pkg'),
    ]);
    const require = createRequire(import.meta.url);
    const wasmText = require(resolve(dir, `pkg/${name}.js`))[method]();
    writeFileSync(resolve(dir, 'wasm.json'), wasmText);
    const wasm = JSON.parse(wasmText);
    if (crate === 'engine_assets') {
      assert.equal(wasm.codecs.length, native.codecs.length);
      const floats = (bits) => {
        const a = new Uint32Array(bits);
        return new Float32Array(a.buffer);
      };
      report.codec_samples = native.codecs.map((a, index) => {
        const b = wasm.codecs[index];
        assert.deepEqual(b.metadata, a.metadata, 'Exact codec admission/frame metadata');
        assert.equal(b.encoded_sha256, a.encoded_sha256);
        const left = floats(a.pcm_bits),
          right = floats(b.pcm_bits);
        assert.equal(left.length, right.length);
        let peak = 0,
          squares = 0;
        for (let i = 0; i < left.length; i++) {
          assert(Number.isFinite(left[i]) && Number.isFinite(right[i]));
          const error = Math.abs(left[i] - right[i]);
          peak = Math.max(peak, error);
          squares += error * error;
        }
        const rms = Math.sqrt(squares / left.length);
        // PCM is device output, not checkpoint state. Bound every sample below
        // -100dBFS and RMS below -120dBFS; retain both complete unrounded bit arrays.
        assert(peak <= 1e-5 && rms <= 1e-6, 'Decoded PCM exceeds device numerical error budget');
        return {
          codec: a.metadata.codec,
          samples: left.length,
          peak_error: peak,
          rms_error: rms,
          native_sha256: a.pcm_sha256,
          wasm_sha256: b.pcm_sha256,
        };
      });
    } else
      assert.deepEqual(
        wasm,
        native,
        'Exact complete simulation, room intent and saved continuation',
      );
    report.cases.push({
      crate,
      name,
      passed: true,
      wasm_sha256: createHash('sha256')
        .update(readFileSync(resolve(root, binary)))
        .digest('hex'),
    });
  }
  report.passed = true;
  report.scope =
    'Exact native/Wasm room acoustics, imported impulse intent, independent source speed and saved continuation; exact codec metadata and measured complete PCM numerical differences (unrounded bit arrays retained). SDK fixtures only; no new game.';
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
