// Native and Wasm execution of engine_numeric::BigNum must agree bit for bit on
// every oracle vector (transcendentals included), every exact result must equal
// the Python oracle, every transcendental must be within its tolerance, and the
// bench targets must hold. Run from the worktree root:
//   node crates/engine_numeric/examples/verify_bignum.mjs [--vectors P] [--no-bench] [--report P]
// --vectors checks another file in the same format (the EI-029 stress files from
// `scripts/bignum-oracle.py --stress`), --no-bench skips the timing section and
// --report moves the JSON report. Relative paths are relative to the worktree root.
// Follows crates/engine_core/examples/verify_progress.mjs, minus wasm-bindgen:
// the Wasm example is a raw cdylib that needs no imports.
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const wasmPath = 'target/wasm32-unknown-unknown/release/examples/bignum_vectors_wasm.wasm';

const options = {
  vectors: 'test-assets/bignum/vectors.json',
  report: 'test-results/bignum/verify.json',
  bench: true,
};
const argv = process.argv.slice(2);
for (let i = 0; i < argv.length; i++) {
  if (argv[i] === '--no-bench') {
    options.bench = false;
  } else if (argv[i] === '--vectors' || argv[i] === '--report') {
    const name = argv[i].slice(2);
    options[name] = argv[++i];
    if (!options[name]) throw new Error(`--${name} needs a path`);
  } else {
    throw new Error(`unknown argument ${argv[i]}`);
  }
}
const vectorsPath = options.vectors;
const reportPath = resolve(root, options.report);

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
const vectorsBytes = readFileSync(resolve(root, vectorsPath));
const vectorsDoc = JSON.parse(vectorsBytes.toString('utf8'));
const vectors = vectorsDoc.vectors;
const nativeText = run(
  'cargo',
  [
    'run',
    '--locked',
    '--quiet',
    '--release',
    '-p',
    'engine_numeric',
    '--example',
    'bignum_vectors',
    '--',
    vectorsPath,
  ],
  true,
);

// ------------------------------------------------------------------ wasm run
run('cargo', [
  'build',
  '--locked',
  '--release',
  '-p',
  'engine_numeric',
  '--example',
  'bignum_vectors_wasm',
  '--target',
  'wasm32-unknown-unknown',
]);
const { instance } = await WebAssembly.instantiate(readFileSync(resolve(root, wasmPath)), {});
const wasm = instance.exports;
const inPtr = wasm.alloc(vectorsBytes.length);
new Uint8Array(wasm.memory.buffer, inPtr, vectorsBytes.length).set(vectorsBytes);
const status = wasm.run(inPtr, vectorsBytes.length);
if (status !== 0) fail(`wasm run returned status ${status}`);
const wasmText = new TextDecoder().decode(
  new Uint8Array(wasm.memory.buffer, wasm.out_ptr(), wasm.out_len()),
);

// ------------------------------------------- 1. native and Wasm byte-identical
const identical = nativeText === wasmText;
if (!identical) {
  const nativeLines = nativeText.split('\n');
  const wasmLines = wasmText.split('\n');
  const at = nativeLines.findIndex((line, i) => line !== wasmLines[i]);
  const index = at - 2; // two header lines precede the first result
  fail(
    `native and Wasm differ at vector ${index}: ${JSON.stringify(vectors[index])} ` +
      `native ${nativeLines[at]} wasm ${wasmLines[at]}`,
  );
}

// ------------------------------------------------ 2. results against the oracle
const results = JSON.parse(nativeText).results;
if (results.length !== vectors.length || vectorsDoc.count !== vectors.length) {
  fail(
    `result count ${results.length} vs vectors ${vectors.length} (declared ${vectorsDoc.count})`,
  );
}

// value = digits * 10^scale, exactly.
function parseDecimal(text) {
  const negative = text.startsWith('-');
  const body = negative ? text.slice(1) : text;
  const [mantissa, exponent = '0'] = body.split('e');
  const dot = mantissa.indexOf('.');
  const fraction = dot < 0 ? 0 : mantissa.length - dot - 1;
  return {
    negative,
    digits: BigInt(mantissa.replace('.', '')),
    scale: BigInt(exponent) - BigInt(fraction),
  };
}

function f64Decimal(hexBits) {
  const bits = BigInt(hexBits);
  const biased = Number((bits >> 52n) & 0x7ffn);
  const fraction = bits & ((1n << 52n) - 1n);
  const mantissa = biased === 0 ? fraction : fraction | (1n << 52n);
  const exponent = (biased === 0 ? 1 : biased) - 1075;
  const negative = bits >> 63n === 1n;
  if (mantissa === 0n) return { negative, digits: 0n, scale: 0n };
  return exponent >= 0
    ? { negative, digits: mantissa << BigInt(exponent), scale: 0n }
    : { negative, digits: mantissa * 5n ** BigInt(-exponent), scale: BigInt(exponent) };
}

// Returns |out - truth| / allowed, so a ratio <= 1 passes.
function errorRatio(op, out, vector) {
  const bigValued = op !== 'log10' && op !== 'ln';
  const o = bigValued ? parseDecimal(out) : f64Decimal(out);
  const t = parseDecimal(vector.expect);
  const scale = o.scale < t.scale ? o.scale : t.scale;
  if (bigValued) {
    const adjusted = (x) => BigInt(x.digits.toString().length - 1) + x.scale;
    if (adjusted(o) - adjusted(t) > 3n || adjusted(t) - adjusted(o) > 3n) return Infinity;
  }
  const signed = (x) => (x.negative ? -1n : 1n) * x.digits * 10n ** (x.scale - scale);
  const O = signed(o);
  const T = signed(t);
  const diff = O > T ? O - T : T - O;
  if (bigValued) return Number((diff * 10n ** 30n) / T) / 1e30 / vector.tol; // relative
  return Number(`${diff}e${scale}`) / vector.tol; // absolute
}

const perOp = {};
let mismatches = 0;
vectors.forEach((vector, index) => {
  const out = results[index];
  const stats = (perOp[vector.op] ??= { count: 0, exact_mismatches: 0 });
  stats.count += 1;
  if (vector.tol === undefined) {
    if (out !== vector.expect) {
      stats.exact_mismatches += 1;
      if (mismatches++ < 20) {
        fail(`vector ${index} ${JSON.stringify(vector)} expected ${vector.expect} got ${out}`);
      }
    }
    return;
  }
  let ratio;
  try {
    ratio = errorRatio(vector.op, out, vector);
  } catch {
    ratio = Infinity; // an error name or other non-number where a number was expected
  }
  stats.max_error_ratio = Math.max(stats.max_error_ratio ?? 0, ratio);
  if (!(ratio <= 1)) {
    stats.exact_mismatches += 1;
    if (mismatches++ < 20) {
      fail(`vector ${index} ${JSON.stringify(vector)} got ${out}, error ratio ${ratio}`);
    }
  }
});

// -------------------------------------------------------------------- 3. bench
const OPS = ['checked_add', 'checked_mul', 'checked_div', 'checked_powi', 'pow_f64'];
const TARGET_NS = {
  checked_add: 60,
  checked_mul: 60,
  checked_div: 150,
  checked_powi: 300,
  pow_f64: 300,
};
const WASM_FACTOR = 4;
const PASSES = 1000;
const PAIRS = 1000;
const TRIALS = 5;

let bench = null;
if (options.bench) {
  const native = JSON.parse(
    run(
      'cargo',
      [
        'run',
        '--locked',
        '--quiet',
        '--release',
        '-p',
        'engine_numeric',
        '--example',
        'bignum_bench',
      ],
      true,
    ),
  );
  const wasmNs = {};
  OPS.forEach((name, op) => {
    wasm.bench(op, 5); // warm up
    const trials = [];
    for (let i = 0; i < TRIALS; i++) {
      const start = performance.now();
      wasm.bench(op, PASSES);
      trials.push(performance.now() - start);
    }
    trials.sort((a, b) => a - b);
    wasmNs[name] = Math.round(((trials[TRIALS >> 1] * 1e6) / (PASSES * PAIRS)) * 10) / 10;
  });
  bench = { native_ns: native, wasm_ns: wasmNs, target_ns: TARGET_NS, wasm_over_native: {} };
  for (const name of OPS) {
    bench.wasm_over_native[name] = Math.round((wasmNs[name] / native[name]) * 100) / 100;
    if (!(native[name] <= TARGET_NS[name])) {
      fail(`${name} native ${native[name]} ns exceeds ${TARGET_NS[name]} ns`);
    }
    if (!(wasmNs[name] <= WASM_FACTOR * native[name])) {
      fail(`${name} wasm ${wasmNs[name]} ns exceeds ${WASM_FACTOR}x native ${native[name]} ns`);
    }
  }
}

// ---------------------------------------------------------------------- report
let sha = 'unknown';
try {
  sha = run('git', ['rev-parse', 'HEAD'], true).trim();
} catch {
  // not a git checkout: leave unknown
}
const report = {
  ok: failures.length === 0,
  engine_sha: sha,
  vectors_path: vectorsPath,
  vectors: vectors.length,
  native_wasm_byte_identical: identical,
  per_op: perOp,
  bench,
  failures,
};
mkdirSync(dirname(reportPath), { recursive: true });
writeFileSync(reportPath, JSON.stringify(report, null, 2) + '\n');
console.log(
  JSON.stringify(
    { ok: report.ok, vectors: report.vectors, native_wasm_byte_identical: identical, bench },
    null,
    2,
  ),
);
if (!report.ok) process.exit(1);
