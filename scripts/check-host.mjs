// Controlled host/editor harnesses only; real browser/device acceptance is separate.
import { spawn } from 'node:child_process';
import { availableParallelism } from 'node:os';
import { resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));

// Keep each harness in its own process: several install mock browser globals.
// Every check uses isolated in-memory state, ephemeral port 0, or mkdtemp dirs,
// so independent harnesses can safely run in a bounded worker pool.
export const hostChecks = [
  'check-browser-tools.mjs',
  'check-format-rust.mjs',
  'check-node-fixture-bindings.mjs',
  'check-editor-recovery.mjs',
  'check-studio-controls.mjs',
  'check-game-host.mjs',
  'check-controller-device.mjs',
  'check-network-host.mjs',
  'check-network-view-runtime.mjs',
  'check-browser-net-transport.mjs',
  'check-game-host-ui.mjs',
  'check-ui-text-host.mjs',
  'check-ui-stylized-host.mjs',
  'check-ui-images-host.mjs',
  'check-ui-checks.mjs',
  'check-verify-ui.mjs',
  'check-ui-widgets-host.mjs',
  'check-ui-drag-host.mjs',
  'check-ui-popup-host.mjs',
  'check-debug-panel.mjs',
  'check-capture-batch.mjs',
  'check-capture-scene.mjs',
  'check-verify-simulation.mjs',
  'check-replay-sources.mjs',
  'check-compare-runtime-replay.mjs',
  'check-signal-mission-workload.mjs',
  'check-verification-snapshots.mjs',
  'check-studio-debug-preview.mjs',
  'check-studio-replay.mjs',
  'check-visual-preview-host.mjs',
  'check-character-authoring.mjs',
  'check-studio-progress.mjs',
  'check-navigation-overlay.mjs',
  'check-world-host.mjs',
  'check-world-preload.mjs',
  'check-render-staging.mjs',
  'check-renderer-recovery.mjs',
  'check-chunk-pages-host.mjs',
  'check-mesh-streaming-host.mjs',
  'check-render-program-host.mjs',
  'check-instance-host.mjs',
  'check-rig-clips-krig2-host.mjs',
  'check-browser-profiler.mjs',
  'check-performance-campaign.mjs',
  'check-performance-campaign-acceptance.mjs',
  'check-player-observation-contract.mjs',
  'check-effects-panel.mjs',
  'check-content2d-panels.mjs',
  'check-studio-visual-authoring.mjs',
  'check-studio-ui-overlay-scrubber.mjs',
  'check-studio-schedule-diff.mjs',
  'check-studio-script-fx.mjs',
  'check-script-panel.mjs',
  'check-perf-audit-ui.mjs',
  'check-audio-host.mjs',
  'check-audio-effects-host.mjs',
  'check-audio-reverb-host.mjs',
  'check-audio-stretch-host.mjs',
  'check-audio-stream.mjs',
  'check-audio-panel.mjs',
  'check-desktop-storage.mjs',
  'check-desktop-performance-contract.mjs',
  'check-progress-storage.mjs',
  'check-progress-cloud.mjs',
  'check-progress-admission.mjs',
  'check-ship-shell-host.mjs',
  'check-ship-persistence-host.mjs',
  'check-ship-telemetry-host.mjs',
  'check-pixel-receipt-host.mjs',
];

// Slowest subprocess-heavy checks; scheduled first in parallel mode (LPT) so
// they never become late tail stragglers, and excluded only in `--tier fast`.
export const slowHostChecks = new Set([
  'check-verify-ui.mjs',
  'check-verify-simulation.mjs',
  'check-compare-runtime-replay.mjs',
]);

const heavyFirstPriority = [
  'check-verify-ui.mjs',
  'check-verify-simulation.mjs',
  'check-compare-runtime-replay.mjs',
  'check-verification-snapshots.mjs',
  'check-replay-sources.mjs',
  'check-capture-scene.mjs',
  'check-ship-persistence-host.mjs',
  'check-ship-telemetry-host.mjs',
];

const defaultJobs = Math.max(1, Math.min(8, availableParallelism()));

function usage() {
  console.log(`Usage: node scripts/check-host.mjs [options]

Options:
  --tier fast|full   Run fast subset (skips 3 heavy subprocess checks) or full suite (default: full)
  --jobs N, -j N     Max concurrent host checks (default: ${defaultJobs})
  --serial           Run checks sequentially in canonical order (equivalent to --jobs 1 --fail-fast)
  --filter SUBSTR    Only run checks whose filename contains SUBSTR (repeatable or comma-separated)
  --fail-fast        Stop launching new checks after the first failure
  --list             Print selected checks and exit
  --verbose          Print stdout/stderr for passing checks too
  --help, -h         Show this help text`);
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
    tier: 'full',
    jobs: defaultJobs,
    jobsExplicit: false,
    serial: false,
    filters: [],
    failFast: false,
    list: false,
    verbose: false,
    help: false,
  };
  for (let index = 0; index < argv.length; index++) {
    const arg = argv[index];
    if (arg === '--help' || arg === '-h') {
      options.help = true;
    } else if (arg === '--serial') {
      options.serial = true;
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
      options.jobsExplicit = true;
    } else if (arg.startsWith('--jobs=')) {
      options.jobs = parsePositiveInt(arg.slice('--jobs='.length), '--jobs');
      options.jobsExplicit = true;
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
  if (options.serial) {
    options.jobs = 1;
    options.failFast = true;
  }
  return options;
}

export function selectChecks(checks, filters, tier = 'full') {
  const tierFiltered =
    tier === 'fast' ? checks.filter((check) => !slowHostChecks.has(check)) : [...checks];
  if (!filters.length) return tierFiltered;
  const needles = filters.map((item) => item.toLowerCase());
  return tierFiltered.filter((check) => {
    const lower = check.toLowerCase();
    return needles.some((needle) => lower.includes(needle));
  });
}

function orderForExecution(checks, serial) {
  if (serial) return [...checks];
  const rank = new Map(heavyFirstPriority.map((name, idx) => [name, idx]));
  return [...checks].sort((a, b) => {
    const ra = rank.has(a) ? rank.get(a) : Number.MAX_SAFE_INTEGER;
    const rb = rank.has(b) ? rank.get(b) : Number.MAX_SAFE_INTEGER;
    return ra - rb;
  });
}

function formatSeconds(ms) {
  return `${(ms / 1000).toFixed(2)}s`;
}

function runCheckProcess(check, activeChildren) {
  const script = fileURLToPath(new URL(`host/${check}`, import.meta.url));
  const started = performance.now();
  return new Promise((resolve) => {
    const stdoutChunks = [];
    const stderrChunks = [];
    const child = spawn(process.execPath, [script], {
      cwd: root,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    activeChildren.add(child);
    child.stdout.on('data', (chunk) => stdoutChunks.push(chunk));
    child.stderr.on('data', (chunk) => stderrChunks.push(chunk));
    child.on('error', (error) => {
      activeChildren.delete(child);
      resolve({
        check,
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
      resolve({
        check,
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

function emitResultOutput(result, stream) {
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

  const selected = selectChecks(hostChecks, options.filters, options.tier);
  if (selected.length === 0) {
    console.error(
      `No host checks matched tier=${options.tier} filter(s): ${options.filters.map((f) => JSON.stringify(f)).join(', ')}`,
    );
    process.exit(2);
  }

  if (options.list) {
    for (const check of selected) console.log(check);
    return;
  }

  const queue = orderForExecution(selected, options.serial);
  const concurrency = Math.min(options.jobs, queue.length);
  const modeLabel = options.serial
    ? `tier=${options.tier}, serial`
    : `tier=${options.tier}, parallel (${concurrency} workers)`;
  console.log(`Running ${queue.length}/${hostChecks.length} host checks [${modeLabel}]...`);

  const activeChildren = new Set();
  const stopAll = (signal) => {
    for (const child of activeChildren) {
      try {
        child.kill(signal);
      } catch {
        // Ignore already-exited children.
      }
    }
    process.exit(signal === 'SIGINT' ? 130 : 143);
  };
  process.once('SIGINT', () => stopAll('SIGINT'));
  process.once('SIGTERM', () => stopAll('SIGTERM'));

  const suiteStarted = performance.now();
  const results = [];
  let nextIndex = 0;
  let completed = 0;
  let stopScheduling = false;

  async function worker() {
    while (true) {
      if (stopScheduling) return;
      const current = nextIndex++;
      if (current >= queue.length) return;
      const check = queue[current];
      const result = await runCheckProcess(check, activeChildren);
      results.push(result);
      completed++;
      const tag = result.passed
        ? 'PASS'
        : result.signal
          ? `FAIL (${result.signal})`
          : `FAIL (exit ${result.code})`;
      const line = `[${tag}] (${completed}/${queue.length}) ${check} (${formatSeconds(result.elapsedMs)})`;
      if (result.passed) {
        console.log(line);
        if (options.verbose) emitResultOutput(result, process.stdout);
      } else {
        console.error(line);
        if (result.error) console.error(`  spawn error: ${result.error}`);
        emitResultOutput(result, process.stderr);
        if (options.failFast) stopScheduling = true;
      }
    }
  }

  await Promise.all(Array.from({ length: concurrency }, () => worker()));

  const totalElapsedMs = performance.now() - suiteStarted;
  const sumElapsedMs = results.reduce((acc, item) => acc + item.elapsedMs, 0);
  const passedCount = results.filter((item) => item.passed).length;
  const failed = results.filter((item) => !item.passed);
  const slowest = [...results].sort((a, b) => b.elapsedMs - a.elapsedMs).slice(0, 5);

  console.log('\n--- Host check summary ---');
  console.log(
    `Result: ${passedCount} passed, ${failed.length} failed (${results.length}/${selected.length} executed)`,
  );
  const speedup = totalElapsedMs > 0 ? sumElapsedMs / totalElapsedMs : 1;
  console.log(
    `Timing: ${formatSeconds(totalElapsedMs)} wall-clock (${formatSeconds(sumElapsedMs)} cumulative, ${speedup.toFixed(2)}x parallelism, ${concurrency} workers)`,
  );
  console.log('Slowest 5 checks:');
  for (const item of slowest) {
    console.log(`  ${formatSeconds(item.elapsedMs).padStart(7)}  ${item.check}`);
  }
  if (failed.length > 0) {
    console.error('\nFailed host checks:');
    for (const item of failed) {
      const reason = item.error
        ? item.error
        : item.signal
          ? `signal ${item.signal}`
          : `exit ${item.code}`;
      console.error(`  - ${item.check} (${reason}, ${formatSeconds(item.elapsedMs)})`);
    }
    process.exit(failed[0].code || 1);
  }
  console.log(`\nAll ${passedCount} host checks passed.`);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  await main();
}
