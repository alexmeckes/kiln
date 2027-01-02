// Unified parallel Playwright browser suite runner with shared Chromium server reuse.
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, rm } from 'node:fs/promises';
import { availableParallelism, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';
import {
  startSharedBrowserServer,
  startSharedStaticServer,
  buildSharedBrowserEnv,
} from './shared-runner.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const defaultJobs = Math.max(1, Math.min(4, availableParallelism()));

export const browserSuites = [
  {
    id: 'player',
    label: 'Shipped player runtime and recovery checks',
    script: 'scripts/browser/check-player.mjs',
    tier: 'fast',
    usesBrowser: false,
    needsOutput: false,
    supportsBackend: false,
    supportsSoftware: false,
    supportsHeaded: false,
  },
  {
    id: 'capture-state',
    label: 'Capture state exact equality and diagnostic checks',
    script: 'scripts/browser/check-capture-state.mjs',
    tier: 'fast',
    usesBrowser: false,
    needsOutput: false,
    supportsBackend: false,
    supportsSoftware: false,
    supportsHeaded: false,
  },
  {
    id: 'ship-recovery',
    label: 'Ship save recovery across IndexedDB connections',
    script: 'scripts/browser/check-ship-recovery.mjs',
    tier: 'fast',
    usesBrowser: true,
    needsOutput: false,
    supportsBackend: false,
    supportsSoftware: false,
    supportsHeaded: false,
  },
  {
    id: 'studio-replay',
    label: 'Studio replay and regression review',
    script: 'scripts/browser/check-studio-replay.mjs',
    tier: 'full',
    usesBrowser: true,
    needsOutput: false,
    supportsBackend: false,
    supportsSoftware: false,
    supportsHeaded: false,
  },
  {
    id: 'verify-player',
    label: 'Player verification readiness and failure paths',
    script: 'scripts/browser/check-verify-player.mjs',
    tier: 'fast',
    usesBrowser: true,
    needsOutput: false,
    supportsBackend: false,
    supportsSoftware: false,
    supportsHeaded: false,
  },
  {
    id: 'physics-joints-browser',
    label: 'Jointed mechanisms in the browser',
    script: 'scripts/browser/check-physics-joints-browser.mjs',
    tier: 'full',
    usesBrowser: true,
    needsOutput: true,
    supportsBackend: true,
    supportsSoftware: true,
    supportsHeaded: true,
  },
  {
    id: 'particles-browser',
    label: 'Particle rendering, saturation and active saves',
    // Measures 8,192 active particles for 60 frames. On the shared software
    // renderer this can starve a neighboring Studio startup or screenshot.
    exclusiveSoftware: true,
    script: 'scripts/browser/check-particles-browser.mjs',
    tier: 'full',
    usesBrowser: true,
    needsOutput: true,
    supportsBackend: true,
    supportsSoftware: true,
    supportsHeaded: true,
  },
  {
    id: 'ui-browser',
    label: 'Responsive UI, focus, scrolling and simultaneous touch',
    script: 'scripts/browser/check-ui-browser.mjs',
    tier: 'full',
    usesBrowser: true,
    needsOutput: true,
    supportsBackend: true,
    supportsSoftware: true,
    supportsHeaded: true,
  },
  {
    id: 'sprites-browser',
    label: 'Sprite atlas playback, flips and active saves',
    script: 'scripts/browser/check-sprites-browser.mjs',
    tier: 'full',
    usesBrowser: true,
    needsOutput: true,
    supportsBackend: true,
    supportsSoftware: true,
    supportsHeaded: true,
  },
  {
    id: 'content2d-studio',
    label: 'Shared sprite and map Studio authoring',
    script: 'scripts/browser/check-content2d-studio.mjs',
    tier: 'full',
    usesBrowser: true,
    needsOutput: true,
    supportsBackend: true,
    supportsSoftware: true,
    supportsHeaded: false,
  },
  {
    id: 'audio-browser',
    label: 'Browser audio graph and output',
    // Run each offline audio render against its original 15-second guard
    // without other checks competing for the software browser.
    exclusiveSoftware: true,
    script: 'scripts/browser/check-audio-browser.mjs',
    tier: 'full',
    usesBrowser: true,
    needsOutput: true,
    supportsBackend: false,
    supportsSoftware: false,
    supportsHeaded: true,
  },
  {
    id: 'audio-studio',
    label: 'Guarded mixer authoring and isolated audition',
    script: 'scripts/browser/check-audio-studio.mjs',
    tier: 'full',
    usesBrowser: true,
    needsOutput: true,
    supportsBackend: true,
    supportsSoftware: true,
    supportsHeaded: false,
  },
];

// CI runs the suite as two jobs. These checks take about as long as all the others
// plus the conformance checks that run beside them. A new check joins `rest`.
const longChecks = ['studio-replay', 'verify-player', 'sprites-browser'];
export const suiteShards = ['long', 'rest'];

function usage() {
  console.log(`Usage: node scripts/browser/run-suite.mjs [options]

Options:
  --tier fast|full      Suite tier to run: fast smoke or full SDK browser checks (default: fast)
  --jobs N, -j N        Max concurrent browser checks (default: ${defaultJobs})
  --backend NAME        Renderer backend for GPU checks: webgl | webgpu | all (default: webgl)
  --software            Force software SwiftShader WebGL in Chromium and supporting checks
  --headed              Run Chromium headed where supported
  --filter SUBSTR       Run only checks matching SUBSTR in id, script, or label (repeatable/comma)
  --shard long|rest     Run only one of CI's two halves of the selected checks
  --output-dir DIR      Base directory for per-check evidence subdirectories (retained on exit)
  --static-dir DIR      Start an optional shared static HTTP server exposed via KILN_SHARED_STATIC_URL
  --no-shared-browser   Launch a separate Chromium per check instead of reusing one BrowserServer
  --fail-fast           Stop scheduling new checks after the first failure
  --list                Print selected checks and exit
  --verbose             Print stdout/stderr of passing checks too
  --help, -h            Show this help text`);
}

function parsePositiveInt(value, flag) {
  const parsed = Number(value);
  if (!Number.isSafeInteger(parsed) || parsed < 1) {
    throw new Error(`${flag} must be a positive integer (received ${JSON.stringify(value)})`);
  }
  return parsed;
}

export function parseArgs(argv = process.argv.slice(2)) {
  const options = {
    tier: 'fast',
    jobs: defaultJobs,
    backend: 'webgl',
    software: false,
    headed: false,
    filters: [],
    shard: null,
    outputDir: null,
    staticDir: null,
    sharedBrowser: true,
    failFast: false,
    list: false,
    verbose: false,
    help: false,
  };
  for (let index = 0; index < argv.length; index++) {
    const arg = argv[index];
    if (arg === '--help' || arg === '-h') {
      options.help = true;
    } else if (arg === '--software') {
      options.software = true;
    } else if (arg === '--headed') {
      options.headed = true;
    } else if (arg === '--no-shared-browser') {
      options.sharedBrowser = false;
    } else if (arg === '--fail-fast') {
      options.failFast = true;
    } else if (arg === '--list') {
      options.list = true;
    } else if (arg === '--verbose') {
      options.verbose = true;
    } else if (arg === '--tier') {
      if (index + 1 >= argv.length) throw new Error('--tier requires fast or full');
      options.tier = argv[++index];
    } else if (arg.startsWith('--tier=')) {
      options.tier = arg.slice('--tier='.length);
    } else if (arg === '--jobs' || arg === '-j') {
      if (index + 1 >= argv.length) throw new Error(`${arg} requires a value`);
      options.jobs = parsePositiveInt(argv[++index], arg);
    } else if (arg.startsWith('--jobs=')) {
      options.jobs = parsePositiveInt(arg.slice('--jobs='.length), '--jobs');
    } else if (arg === '--backend') {
      if (index + 1 >= argv.length) throw new Error('--backend requires webgl, webgpu, or all');
      options.backend = argv[++index];
    } else if (arg.startsWith('--backend=')) {
      options.backend = arg.slice('--backend='.length);
    } else if (arg === '--shard') {
      if (index + 1 >= argv.length) throw new Error('--shard requires long or rest');
      options.shard = argv[++index];
    } else if (arg.startsWith('--shard=')) {
      options.shard = arg.slice('--shard='.length);
    } else if (arg === '--output-dir') {
      if (index + 1 >= argv.length) throw new Error('--output-dir requires a path');
      options.outputDir = resolve(argv[++index]);
    } else if (arg.startsWith('--output-dir=')) {
      options.outputDir = resolve(arg.slice('--output-dir='.length));
    } else if (arg === '--static-dir') {
      if (index + 1 >= argv.length) throw new Error('--static-dir requires a path');
      options.staticDir = resolve(argv[++index]);
    } else if (arg.startsWith('--static-dir=')) {
      options.staticDir = resolve(arg.slice('--static-dir='.length));
    } else if (arg === '--filter') {
      if (index + 1 >= argv.length) throw new Error('--filter requires a value');
      for (const part of argv[++index].split(',')) {
        const trimmed = part.trim();
        if (trimmed) options.filters.push(trimmed);
      }
    } else if (arg.startsWith('--filter=')) {
      for (const part of arg.slice('--filter='.length).split(',')) {
        const trimmed = part.trim();
        if (trimmed) options.filters.push(trimmed);
      }
    } else {
      throw new Error(`Unknown option: ${arg}`);
    }
  }
  if (!['fast', 'full'].includes(options.tier)) {
    throw new Error(`--tier must be "fast" or "full" (received ${JSON.stringify(options.tier)})`);
  }
  if (options.shard !== null && !suiteShards.includes(options.shard)) {
    throw new Error(`--shard must be "long" or "rest" (received ${JSON.stringify(options.shard)})`);
  }
  if (!['webgl', 'webgpu', 'all'].includes(options.backend)) {
    throw new Error(
      `--backend must be "webgl", "webgpu", or "all" (received ${JSON.stringify(options.backend)})`,
    );
  }
  return options;
}

export function selectSuites(suites, { tier = 'fast', filters = [], shard = null } = {}) {
  const byTier = suites.filter(
    (entry) =>
      (tier !== 'fast' || entry.tier === 'fast') &&
      (shard === null || longChecks.includes(entry.id) === (shard === 'long')),
  );
  if (!filters.length) return byTier;
  const needles = filters.map((item) => item.toLowerCase());
  return byTier.filter((entry) => {
    const haystack = `${entry.id} ${entry.script} ${entry.label}`.toLowerCase();
    return needles.some((needle) => haystack.includes(needle));
  });
}

export function buildSuiteCommand(entry, options, outputRoot) {
  const args = [resolve(root, entry.script)];
  if (entry.needsOutput) {
    args.push('--output', join(outputRoot, entry.id));
  }
  if (entry.supportsBackend) {
    args.push('--backend', options.backend);
  }
  if (entry.supportsSoftware && options.software) {
    args.push('--software');
  }
  if (entry.supportsHeaded && options.headed) {
    args.push('--headed');
  }
  return args;
}

function formatSeconds(ms) {
  return `${(ms / 1000).toFixed(2)}s`;
}

function runSuiteProcess(entry, args, extraEnv, activeChildren) {
  const started = performance.now();
  return new Promise((resolvePromise) => {
    const stdoutChunks = [];
    const stderrChunks = [];
    const child = spawn(process.execPath, args, {
      cwd: root,
      env: { ...process.env, ...extraEnv },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    activeChildren.add(child);
    child.stdout.on('data', (chunk) => stdoutChunks.push(chunk));
    child.stderr.on('data', (chunk) => stderrChunks.push(chunk));
    child.on('error', (error) => {
      activeChildren.delete(child);
      resolvePromise({
        entry,
        passed: false,
        code: 1,
        signal: null,
        error: error.message,
        elapsedMs: performance.now() - started,
        stdout: Buffer.concat(stdoutChunks).toString('utf8'),
        stderr: Buffer.concat(stderrChunks).toString('utf8'),
      });
    });
    child.on('close', (code, signal) => {
      activeChildren.delete(child);
      resolvePromise({
        entry,
        passed: code === 0 && !signal,
        code: code ?? 1,
        signal,
        error: null,
        elapsedMs: performance.now() - started,
        stdout: Buffer.concat(stdoutChunks).toString('utf8'),
        stderr: Buffer.concat(stderrChunks).toString('utf8'),
      });
    });
  });
}

function emitOutput(result, stream) {
  const out = result.stdout.trimEnd();
  const err = result.stderr.trimEnd();
  if (out) stream.write(`${out}\n`);
  if (err) process.stderr.write(`${err}\n`);
}

async function main() {
  let options;
  try {
    options = parseArgs();
  } catch (error) {
    console.error(`Error: ${error.message}`);
    usage();
    process.exit(2);
  }
  if (options.help) {
    usage();
    return;
  }

  const selected = selectSuites(browserSuites, options);
  if (selected.length === 0) {
    console.error(
      `No browser checks matched tier=${options.tier} shard=${options.shard ?? 'all'} filter(s): ${options.filters.map((f) => JSON.stringify(f)).join(', ')}`,
    );
    process.exit(2);
  }

  if (options.list) {
    for (const entry of selected) {
      const mode = entry.usesBrowser ? 'browser' : 'node';
      console.log(
        `${entry.id.padEnd(24)} [${entry.tier.padEnd(4)} | ${mode.padEnd(7)}] ${entry.script}`,
      );
    }
    return;
  }

  const needsOutput = selected.some((entry) => entry.needsOutput);
  let outputRoot = options.outputDir;
  let ownsOutputRoot = false;
  if (needsOutput) {
    if (outputRoot) {
      await mkdir(outputRoot, { recursive: true });
      outputRoot = await mkdtemp(join(outputRoot, 'run-'));
    } else {
      outputRoot = await mkdtemp(join(tmpdir(), 'kiln-browser-suite-'));
      ownsOutputRoot = true;
    }
  }

  const needsBrowser = selected.some((entry) => entry.usesBrowser);
  const concurrency = Math.min(options.jobs, selected.length);
  const activeChildren = new Set();
  let browserServer = null;
  let sharedStatic = null;

  const cleanup = async () => {
    await Promise.allSettled([
      sharedStatic ? sharedStatic.close() : Promise.resolve(),
      browserServer ? browserServer.close() : Promise.resolve(),
      ownsOutputRoot && outputRoot
        ? rm(outputRoot, { recursive: true, force: true })
        : Promise.resolve(),
    ]);
  };

  const stopAll = async (signal) => {
    for (const child of activeChildren) {
      try {
        child.kill(signal);
      } catch {
        // Ignore already-exited child.
      }
    }
    await cleanup();
    process.exit(signal === 'SIGINT' ? 130 : 143);
  };
  process.once('SIGINT', () => void stopAll('SIGINT'));
  process.once('SIGTERM', () => void stopAll('SIGTERM'));

  const extraEnv = {};
  const suiteStarted = performance.now();

  try {
    if (options.staticDir) {
      sharedStatic = await startSharedStaticServer(options.staticDir);
      Object.assign(extraEnv, sharedStatic.env);
    }

    let browserMode = 'no-browser';
    if (needsBrowser) {
      if (options.sharedBrowser) {
        try {
          const launchStarted = performance.now();
          browserServer = await startSharedBrowserServer({
            software: options.software,
            headed: options.headed,
          });
          Object.assign(
            extraEnv,
            buildSharedBrowserEnv({
              wsEndpoint: browserServer.wsEndpoint,
              args: browserServer.args,
              headed: browserServer.headed,
              staticUrl: sharedStatic ? sharedStatic.url : null,
            }),
          );
          browserMode = `shared-browser (${formatSeconds(performance.now() - launchStarted)} startup)`;
        } catch (error) {
          console.warn(
            `Shared Playwright BrowserServer unavailable (${error.message}); falling back to per-check browser launch.`,
          );
          browserMode = 'per-check-browser';
        }
      } else {
        browserMode = 'per-check-browser';
      }
    }

    console.log(
      `Running ${selected.length} browser checks [tier=${options.tier}, backend=${options.backend}, jobs=${concurrency}, ${browserMode}]...`,
    );

    const results = [];
    const shared = selected.filter((entry) => !options.software || !entry.exclusiveSoftware);
    const exclusive = selected.filter((entry) => options.software && entry.exclusiveSoftware);
    let completed = 0;
    let stopScheduling = false;

    async function worker(queue) {
      while (queue.length && !stopScheduling) {
        const entry = queue.shift();
        const cmdArgs = buildSuiteCommand(entry, options, outputRoot);
        const result = await runSuiteProcess(entry, cmdArgs, extraEnv, activeChildren);
        results.push(result);
        completed++;
        const tag = result.passed
          ? 'PASS'
          : result.signal
            ? `FAIL (${result.signal})`
            : `FAIL (exit ${result.code})`;
        const line = `[${tag}] (${completed}/${selected.length}) ${entry.id} (${formatSeconds(result.elapsedMs)})`;
        if (result.passed) {
          console.log(line);
          if (options.verbose) emitOutput(result, process.stdout);
          // A passing check can still report something, such as a retried screenshot.
          else
            for (const notice of result.stdout.match(/^::notice.*$/gm) ?? []) console.log(notice);
        } else {
          console.error(line);
          if (result.error) console.error(`  spawn error: ${result.error}`);
          emitOutput(result, process.stderr);
          if (options.failFast) stopScheduling = true;
        }
      }
    }

    await Promise.all(Array.from({ length: concurrency }, () => worker(shared)));
    await worker(exclusive);

    const totalElapsedMs = performance.now() - suiteStarted;
    const sumElapsedMs = results.reduce((acc, item) => acc + item.elapsedMs, 0);
    const passedCount = results.filter((item) => item.passed).length;
    const failed = results.filter((item) => !item.passed);
    const slowest = [...results].sort((a, b) => b.elapsedMs - a.elapsedMs).slice(0, 5);

    console.log('\n--- Browser suite summary ---');
    console.log(
      `Result: ${passedCount} passed, ${failed.length} failed (${results.length}/${selected.length} executed)`,
    );
    const speedup = totalElapsedMs > 0 ? sumElapsedMs / totalElapsedMs : 1;
    console.log(
      `Timing: ${formatSeconds(totalElapsedMs)} wall-clock (${formatSeconds(sumElapsedMs)} cumulative, ${speedup.toFixed(2)}x parallelism, ${concurrency} workers)`,
    );
    console.log('Slowest checks:');
    for (const item of slowest) {
      console.log(`  ${formatSeconds(item.elapsedMs).padStart(7)}  ${item.entry.id}`);
    }

    if (failed.length > 0) {
      console.error('\nFailed browser checks:');
      for (const item of failed) {
        const reason = item.error
          ? item.error
          : item.signal
            ? `signal ${item.signal}`
            : `exit ${item.code}`;
        console.error(`  - ${item.entry.id} (${reason}, ${formatSeconds(item.elapsedMs)})`);
      }
      process.exitCode = failed[0].code || 1;
      return;
    }

    console.log(`\nAll ${passedCount} browser checks passed.`);
  } finally {
    await cleanup();
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  await main();
}
