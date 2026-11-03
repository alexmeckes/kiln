// Native and Wasm execution of platform admission must agree bit for bit: the same
// seeded lanes (valid envelopes of every host kind mixed with garbage) give the same
// per-step canonical hash of `engine.platform@1`, the same final checkpoint hash (tick, seed, resources)
// and the same digest of the durable section bytes of a final `capture_progress`. Every
// lane must grant transactions, so that digest covers ledger records and the finish queue.
// Run from the worktree root:
//   node crates/engine_platform/examples/verify_admission.mjs [--steps N] [--report P]
// The Wasm example is a raw cdylib needing no imports (no wasm-bindgen), following
// crates/engine_numeric/examples/verify_bignum.mjs. Writes the report (default
// test-results/platform/admission-parity.json) and exits 1 on any difference.
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const wasmPath = 'target/wasm32-unknown-unknown/release/examples/admission_parity_wasm.wasm';

const options = { steps: 600, report: 'test-results/platform/admission-parity.json' };
const argv = process.argv.slice(2);
for (let i = 0; i < argv.length; i++) {
  if (argv[i] === '--steps' || argv[i] === '--report') {
    const name = argv[i].slice(2);
    options[name] = name === 'steps' ? Number(argv[++i]) : argv[++i];
    if (!options[name]) throw new Error(`--${name} needs a value`);
  } else {
    throw new Error(`unknown argument ${argv[i]}`);
  }
}

const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: 1 << 29,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });

const failures = [];
const fail = (message) => {
  failures.push(message);
  console.error(`FAIL: ${message}`);
};

// ---------------------------------------------------------------- native run
const nativeText = run(
  'cargo',
  [
    'run',
    '--locked',
    '--quiet',
    '--release',
    '-p',
    'engine_platform',
    '--example',
    'admission_parity',
    '--',
    String(options.steps),
  ],
  true,
);

// ------------------------------------------------------------------ wasm run
run('cargo', [
  'build',
  '--locked',
  '--release',
  '-p',
  'engine_platform',
  '--example',
  'admission_parity_wasm',
  '--target',
  'wasm32-unknown-unknown',
]);
const { instance } = await WebAssembly.instantiate(readFileSync(resolve(root, wasmPath)), {});
const wasm = instance.exports;
const status = wasm.run(options.steps);
if (status !== 0) fail(`wasm run returned status ${status}`);
const wasmText = new TextDecoder().decode(
  new Uint8Array(wasm.memory.buffer, wasm.out_ptr(), wasm.out_len()),
);

// ------------------------------------------- 1. native and Wasm byte-identical
const identical = nativeText === wasmText;
if (!identical) {
  const native = JSON.parse(nativeText);
  const other = JSON.parse(wasmText);
  native.lanes.forEach((lane, index) => {
    const twin = other.lanes[index];
    const at = lane.hashes.findIndex((hash, step) => hash !== twin?.hashes[step]);
    if (at >= 0) fail(`seed ${lane.seed} differs at step ${at}`);
    else if (lane.checkpoint !== twin?.checkpoint) fail(`seed ${lane.seed} checkpoint differs`);
    else if (lane.progress !== twin?.progress) fail(`seed ${lane.seed} durable section differs`);
  });
  fail('native and Wasm documents are not byte-identical');
}

// -------------------------------------------- 2. the lanes ran and exercised state
const document = JSON.parse(nativeText);
const lanes = document.lanes.map((lane) => {
  if (lane.steps !== options.steps)
    fail(`seed ${lane.seed} ran ${lane.steps} of ${options.steps} steps`);
  if (lane.errors.length) fail(`seed ${lane.seed} step errors: ${lane.errors.join('; ')}`);
  const distinct = new Set(lane.hashes).size;
  if (distinct < options.steps / 4)
    fail(`seed ${lane.seed} reached only ${distinct} distinct states`);
  if (!/^[0-9a-f]{64}$/.test(lane.checkpoint)) fail(`seed ${lane.seed} has no checkpoint`);
  if (!/^[0-9a-f]{64}$/.test(lane.progress))
    fail(`seed ${lane.seed} has no durable section digest`);
  // The durable digest must cover ledger records: every lane grants transactions.
  const ledger = lane.ledger ?? {};
  const granted = (ledger.granted ?? 0) + (ledger.finished ?? 0) + (ledger.revoked ?? 0);
  if (granted === 0) fail(`seed ${lane.seed} granted no purchases.transaction`);
  return {
    seed: lane.seed,
    steps: lane.steps,
    distinct_states: distinct,
    checkpoint: lane.checkpoint,
    progress: lane.progress,
    ledger,
  };
});
// Across the lanes, purchases.finished and purchases.revoked act on granted entries.
for (const state of ['finished', 'revoked']) {
  if (!lanes.some((lane) => lane.ledger[state] > 0)) fail(`no lane holds a ${state} transaction`);
}

const report = {
  steps: options.steps,
  lanes,
  hashes_compared: lanes.reduce((sum, lane) => sum + lane.steps, 0),
  byte_identical: identical,
  native_bytes: nativeText.length,
  wasm_bytes: wasmText.length,
  failures,
};
const reportPath = resolve(root, options.report);
mkdirSync(dirname(reportPath), { recursive: true });
writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`);
console.log(
  `admission parity: ${report.hashes_compared} per-step hashes and ${lanes.length} checkpoints ` +
    `${identical ? 'identical' : 'DIFFERENT'} native vs Wasm (${failures.length} failures)`,
);
process.exit(failures.length ? 1 : 0);
