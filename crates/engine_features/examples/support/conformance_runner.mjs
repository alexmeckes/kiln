// Shared build, locking, wasm-bindgen caching, and multi-dispatch runner for
// consolidated conformance binaries (`conformance_runner` & `physics_conformance_runner`).
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { createRequire } from 'node:module';
import { availableParallelism, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const sleepBuffer = new Int32Array(new SharedArrayBuffer(4));

export const REPO_ROOT = fileURLToPath(new URL('../../../../', import.meta.url));
export const EVIDENCE_DIR = resolve(REPO_ROOT, 'target');

const BINDGEN_EXECUTABLE = process.platform === 'win32' ? 'wasm-bindgen.exe' : 'wasm-bindgen';
const DEFAULT_BINDGEN = resolve(REPO_ROOT, '.tools', 'bin', BINDGEN_EXECUTABLE);
const BINARY_EXT = process.platform === 'win32' ? '.exe' : '';
const LOCK_STALE_MS = 10 * 60 * 1000;
const LOCK_WAIT_TIMEOUT_MS = 15 * 60 * 1000;

export function resolveTargetDir() {
  return process.env.CARGO_TARGET_DIR
    ? resolve(REPO_ROOT, process.env.CARGO_TARGET_DIR)
    : resolve(REPO_ROOT, 'target');
}

export function resolveBindgen() {
  return process.env.WASM_BINDGEN || DEFAULT_BINDGEN;
}

export function resolveNativeBinary(example, profile = 'debug') {
  return resolve(resolveTargetDir(), profile, 'examples', `${example}${BINARY_EXT}`);
}

export function resolveWasmBinary(example) {
  return resolve(
    resolveTargetDir(),
    'wasm32-unknown-unknown',
    'release',
    'examples',
    `${example}.wasm`,
  );
}

export function runSync(program, args, { capture = false, maxBuffer = 64 * 1024 * 1024 } = {}) {
  return execFileSync(program, args, {
    cwd: REPO_ROOT,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}

function sleepMs(ms) {
  Atomics.wait(sleepBuffer, 0, 0, ms);
}

function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) {
    return false;
  }
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error?.code === 'EPERM';
  }
}

function tryBreakStaleLock(lockDir) {
  try {
    const ownerPath = join(lockDir, 'owner.json');
    if (existsSync(ownerPath)) {
      const owner = JSON.parse(readFileSync(ownerPath, 'utf8'));
      if (isPidAlive(owner.pid) && Date.now() - owner.startedAt < LOCK_STALE_MS) {
        return false;
      }
      rmSync(lockDir, { recursive: true, force: true });
      return true;
    }
    const stat = statSync(lockDir);
    if (Date.now() - stat.mtimeMs > LOCK_STALE_MS) {
      rmSync(lockDir, { recursive: true, force: true });
      return true;
    }
  } catch {
    return false;
  }
  return false;
}

function withCrossProcessLock(lockKey, callback) {
  const lockDir = join(tmpdir(), `kiln-conformance-lock-${lockKey}.lock`);
  const waitStartedAt = Date.now();
  let waited = false;
  while (true) {
    try {
      mkdirSync(lockDir);
      writeFileSync(
        join(lockDir, 'owner.json'),
        JSON.stringify({ pid: process.pid, startedAt: Date.now() }),
      );
      break;
    } catch (error) {
      if (error?.code !== 'EEXIST') {
        throw error;
      }
      waited = true;
      if (tryBreakStaleLock(lockDir)) {
        continue;
      }
      if (Date.now() - waitStartedAt > LOCK_WAIT_TIMEOUT_MS) {
        throw new Error(`Timed out waiting for conformance build lock: ${lockDir}`);
      }
      sleepMs(100);
    }
  }
  try {
    return callback({ waited, waitStartedAt });
  } finally {
    rmSync(lockDir, { recursive: true, force: true });
  }
}

export function buildRunnerBinaries({
  pkg,
  example,
  nativeProfile = 'debug',
  nativeOnly = false,
  prebuilt = false,
}) {
  const nativeBin = resolveNativeBinary(example, nativeProfile);
  const wasmPath = resolveWasmBinary(example);
  const targetDir = resolveTargetDir();
  const lockKey = createHash('sha256')
    .update(`${targetDir}:${pkg}:${example}:${nativeProfile}:${nativeOnly ? 'native' : 'both'}`)
    .digest('hex')
    .slice(0, 16);
  const stampPath = join(tmpdir(), `kiln-conformance-stamp-${lockKey}.json`);

  withCrossProcessLock(lockKey, ({ waited, waitStartedAt }) => {
    const haveBinaries = existsSync(nativeBin) && (nativeOnly || existsSync(wasmPath));
    if (prebuilt && haveBinaries) {
      return;
    }
    if (waited && haveBinaries && existsSync(stampPath)) {
      try {
        const stamp = JSON.parse(readFileSync(stampPath, 'utf8'));
        if (stamp.completedAt >= waitStartedAt) {
          return;
        }
      } catch {
        // Rebuild below if stamp is unreadable.
      }
    }
    const nativeArgs = ['build', '--locked', '-p', pkg, '--example', example];
    if (nativeProfile === 'release') {
      nativeArgs.push('--release');
    }
    runSync('cargo', nativeArgs);
    if (!nativeOnly) {
      runSync('cargo', [
        'build',
        '--locked',
        '-p',
        pkg,
        '--example',
        example,
        '--target',
        'wasm32-unknown-unknown',
        '--release',
      ]);
    }
    writeFileSync(stampPath, JSON.stringify({ completedAt: Date.now() }));
  });

  return { nativeBin, wasmPath };
}

function loadCachedNodeBindings(wasmPath, example) {
  const wasmBytes = readFileSync(wasmPath);
  const wasmHash = createHash('sha256').update(wasmBytes).digest('hex').slice(0, 24);
  const cacheDir = join(tmpdir(), 'kiln-conformance-bindings', `${example}-${wasmHash}`);
  const jsEntry = join(cacheDir, `${example}.js`);
  const readyFile = join(cacheDir, '.ready');

  if (!existsSync(readyFile) || !existsSync(jsEntry)) {
    const stagingDir = mkdtempSync(join(tmpdir(), `kiln-conformance-bindgen-${example}-`));
    try {
      runSync(resolveBindgen(), [wasmPath, '--target', 'nodejs', '--out-dir', stagingDir]);
      writeFileSync(join(stagingDir, 'package.json'), '{"type":"commonjs"}\n');
      writeFileSync(join(stagingDir, '.ready'), `${wasmHash}\n`);
      mkdirSync(dirname(cacheDir), { recursive: true });
      try {
        renameSync(stagingDir, cacheDir);
      } catch (error) {
        if (
          error?.code === 'EEXIST' ||
          error?.code === 'ENOTEMPTY' ||
          error?.code === 'EPERM' ||
          error?.code === 'EXDEV'
        ) {
          rmSync(stagingDir, { recursive: true, force: true });
        } else {
          throw error;
        }
      }
    } catch (error) {
      rmSync(stagingDir, { recursive: true, force: true });
      throw error;
    }
  }
  return require(jsEntry);
}

export function runConformanceDemo({
  pkg,
  example,
  demo,
  nativeProfile = 'debug',
  maxBuffer = 64 * 1024 * 1024,
}) {
  const nativeOnly =
    process.env.KILN_CONFORMANCE_NATIVE_ONLY === '1' || process.argv.includes('--native-only');
  const useOrchestratorEnv =
    process.env.KILN_CONFORMANCE_RUNNER_PKG === pkg && process.env.KILN_CONFORMANCE_NATIVE_BIN;

  let nativeBin;
  let wasmPath;
  if (useOrchestratorEnv) {
    nativeBin = process.env.KILN_CONFORMANCE_NATIVE_BIN;
    wasmPath = null;
  } else {
    const built = buildRunnerBinaries({
      pkg,
      example,
      nativeProfile,
      nativeOnly,
      prebuilt: process.env.KILN_CONFORMANCE_PREBUILT === '1',
    });
    nativeBin = built.nativeBin;
    wasmPath = built.wasmPath;
  }

  const nativeText = runSync(nativeBin, ['--demo', demo], { capture: true, maxBuffer });
  const native = JSON.parse(nativeText);

  let wasmText = null;
  let wasm = null;
  if (!nativeOnly) {
    const binding =
      useOrchestratorEnv && process.env.KILN_CONFORMANCE_WASM_BINDING_JS
        ? require(process.env.KILN_CONFORMANCE_WASM_BINDING_JS)
        : loadCachedNodeBindings(wasmPath, example);
    wasmText = binding.run_demo(demo);
    wasm = JSON.parse(wasmText);
  }

  return {
    root: REPO_ROOT,
    evidenceDir: EVIDENCE_DIR,
    nativeOnly,
    nativeText,
    native,
    wasmText,
    wasm,
  };
}

export function writeEvidence(relativePath, content) {
  const fullPath = resolve(EVIDENCE_DIR, relativePath);
  mkdirSync(dirname(fullPath), { recursive: true });
  writeFileSync(fullPath, content);
}

export async function runAllConformanceSuites({ pkg, example, scripts, nativeProfile = 'debug' }) {
  const args = process.argv.slice(2);
  let nativeOnly = process.env.KILN_CONFORMANCE_NATIVE_ONLY === '1';
  let prebuilt = process.env.KILN_CONFORMANCE_PREBUILT === '1';
  let maxWorkers = Math.max(1, Math.min(availableParallelism(), 6));

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === '--native-only') {
      nativeOnly = true;
    } else if (arg === '--prebuilt') {
      prebuilt = true;
    } else if ((arg === '--jobs' || arg === '-j') && i + 1 < args.length) {
      maxWorkers = Math.max(1, Number.parseInt(args[++i], 10) || 1);
    } else {
      console.error(`Unknown argument: ${arg}`);
      process.exit(2);
    }
  }

  const buildStart = Date.now();
  const { nativeBin, wasmPath } = buildRunnerBinaries({
    pkg,
    example,
    nativeProfile,
    nativeOnly,
    prebuilt,
  });
  const buildElapsed = ((Date.now() - buildStart) / 1000).toFixed(1);
  console.log(
    `Built ${pkg}::${example} (${nativeOnly ? 'native only' : 'native + wasm32'}) in ${buildElapsed}s`,
  );

  let bindgenDir = null;
  let bindingJs = '';
  try {
    if (!nativeOnly) {
      const bindStart = Date.now();
      bindgenDir = mkdtempSync(join(tmpdir(), `kiln-conformance-suite-${example}-`));
      runSync(resolveBindgen(), [wasmPath, '--target', 'nodejs', '--out-dir', bindgenDir]);
      writeFileSync(join(bindgenDir, 'package.json'), '{"type":"commonjs"}\n');
      bindingJs = join(bindgenDir, `${example}.js`);
      const bindElapsed = ((Date.now() - bindStart) / 1000).toFixed(1);
      console.log(`Generated wasm-bindgen Node bindings once in ${bindElapsed}s`);
    }

    const childEnv = {
      ...process.env,
      KILN_CONFORMANCE_RUNNER_PKG: pkg,
      KILN_CONFORMANCE_NATIVE_BIN: nativeBin,
      ...(nativeOnly
        ? { KILN_CONFORMANCE_NATIVE_ONLY: '1' }
        : { KILN_CONFORMANCE_WASM_BINDING_JS: bindingJs }),
    };
    if (nativeOnly) {
      delete childEnv.KILN_CONFORMANCE_WASM_BINDING_JS;
    } else {
      delete childEnv.KILN_CONFORMANCE_NATIVE_ONLY;
    }

    const runOne = (scriptRelPath) =>
      new Promise((resolvePromise) => {
        const started = Date.now();
        const child = spawn(process.execPath, [resolve(REPO_ROOT, scriptRelPath)], {
          cwd: REPO_ROOT,
          env: childEnv,
          stdio: ['ignore', 'pipe', 'pipe'],
        });
        let stdout = '';
        let stderr = '';
        child.stdout.on('data', (chunk) => {
          stdout += chunk;
        });
        child.stderr.on('data', (chunk) => {
          stderr += chunk;
        });
        child.on('close', (code) => {
          resolvePromise({
            script: scriptRelPath,
            code: code ?? 1,
            elapsedSec: ((Date.now() - started) / 1000).toFixed(1),
            stdout,
            stderr,
          });
        });
      });

    const queue = [...scripts];
    const failures = [];
    const worker = async () => {
      while (queue.length > 0) {
        const script = queue.shift();
        const result = await runOne(script);
        const status = result.code === 0 ? 'PASS' : `FAIL (exit ${result.code})`;
        console.log(`=== [${status}] ${result.script} (${result.elapsedSec}s) ===`);
        if (result.stdout.trim()) {
          console.log(result.stdout.trimEnd());
        }
        if (result.stderr.trim()) {
          console.error(result.stderr.trimEnd());
        }
        if (result.code !== 0) {
          failures.push({ script: result.script, code: result.code });
        }
      }
    };

    const workers = Array.from({ length: Math.min(maxWorkers, scripts.length) }, () => worker());
    await Promise.all(workers);

    if (failures.length > 0) {
      console.error('Failed verification scripts:', failures);
      process.exit(1);
    }
    console.log(
      `All ${scripts.length} ${pkg} conformance suites passed (${nativeOnly ? 'native only' : 'native + wasm32'}).`,
    );
  } finally {
    if (bindgenDir) {
      rmSync(bindgenDir, { recursive: true, force: true });
    }
  }
}
