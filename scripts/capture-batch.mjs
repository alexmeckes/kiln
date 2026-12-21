// Bounded, headless checkpoint replay and sparse screenshots. One publication is
// verified and frozen per invocation; each worker owns its Wasm heap and renderer.
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir, realpath, stat } from 'node:fs/promises';
import { resolve, dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
import {
  verifyBuildPublication,
  stageVerifiedWeb,
  publicationSummary,
} from './verify/verify-build-publication.mjs';
import { argumentsMap, staticServer, launchBrowser } from './browser/performance-browser.mjs';
import { requireExactCaptureValue } from './dev/compare-capture-state.mjs';

const MIB = 1024 * 1024;
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
function integer(value, min, max, name) {
  assert.ok(Number.isSafeInteger(value) && value >= min && value <= max, `Invalid ${name}`);
  return value;
}
async function boundedJson(path, maxBytes) {
  const info = await stat(path);
  assert.ok(info.isFile() && info.size <= maxBytes, `Oversized or non-file input: ${path}`);
  const bytes = await readFile(path);
  assert.ok(bytes.length <= maxBytes, `Input grew beyond limit: ${path}`);
  return { bytes, value: JSON.parse(bytes) };
}
export function validateBatch(request) {
  assert.equal(request.format, 'engine-capture-batch');
  assert.equal(request.version, 1);
  assert.equal(typeof request.bundle, 'string');
  assert.ok(['auto', 'webgpu', 'webgl'].includes(request.backend ?? 'auto'), 'Invalid backend');
  assert.ok(Array.isArray(request.jobs) && request.jobs.length > 0 && request.jobs.length <= 64);
  const ids = new Set();
  let ticks = 0;
  let captures = 0;
  for (const job of request.jobs) {
    assert.ok(typeof job.id === 'string' && /^[a-zA-Z0-9_-]{1,64}$/.test(job.id));
    assert.ok(!ids.has(job.id), 'Duplicate job id');
    ids.add(job.id);
    ticks += integer(job.ticks, 0, 10000, 'job ticks');
    assert.ok(Array.isArray(job.capture_ticks), 'capture_ticks must be explicit (may be empty)');
    let previous = -1;
    for (const tick of job.capture_ticks) {
      integer(tick, 0, job.ticks, 'capture tick');
      assert.ok(tick > previous, 'Capture ticks must be strictly increasing');
      previous = tick;
      captures++;
    }
    assert.ok(job.actions === undefined || Array.isArray(job.actions), 'Invalid actions');
    assert.ok((job.actions?.length ?? 0) <= job.ticks, 'Action tape exceeds tick count');
    for (const action of job.actions || []) {
      assert.ok(action && typeof action === 'object' && !Array.isArray(action));
      assert.ok(Buffer.byteLength(JSON.stringify(action)) <= 64 * 1024, 'Input exceeds 64 KiB');
    }
    assert.ok(job.expected_bundle === undefined || typeof job.expected_bundle === 'string');
  }
  assert.ok(ticks <= 100000 && captures <= 256, 'Batch exceeds tick/capture budget');
  return {
    workers: integer(request.workers ?? 1, 1, 4, 'workers'),
    width: integer(request.width ?? 1280, 320, 4096, 'width'),
    height: integer(request.height ?? 720, 240, 2160, 'height'),
    timeoutMs: integer(request.timeout_ms ?? 120000, 100, 600000, 'timeout_ms'),
    maxOutputBytes: integer(request.max_output_bytes ?? 256 * MIB, 1, 512 * MIB, 'output budget'),
    backend: request.backend ?? 'auto',
    ticks,
    captures,
  };
}
function validateBundle(bundle) {
  assert.equal(bundle.format, 'engine-debug-bundle');
  assert.ok([1, 2].includes(bundle.version));
  assert.ok(bundle.identity?.state_hash && bundle.scene && bundle.checkpoint);
  assert.ok(bundle.mode === undefined || ['scene', 'session'].includes(bundle.mode));
  assert.ok(
    bundle.mode !== 'session' ||
      (bundle.version === 2 && bundle.world && bundle.session_save && bundle.snapshot),
  );
  integer(bundle.seed, 0, 0xffffffff, 'bundle seed');
  assert.equal(typeof bundle.web_root, 'string');
}

export async function runCaptureBatch({
  requestPath,
  output,
  executable,
  software = false,
  signal,
}) {
  const started = performance.now();
  requestPath = resolve(requestPath);
  output = resolve(output);
  const { bytes: requestBytes, value: request } = await boundedJson(requestPath, 16 * MIB);
  const limits = validateBatch(request);
  assert.ok(['auto', 'webgpu', 'webgl'].includes(limits.backend), 'Invalid backend');
  const { bytes: bundleBytes, value: bundle } = await boundedJson(
    resolve(dirname(requestPath), request.bundle),
    128 * MIB,
  );
  validateBundle(bundle);
  const publication = await verifyBuildPublication({
    webRoot: bundle.web_root,
    buildId: bundle.identity.build_id,
    projectRoot: bundle.project_root,
    executableHash: bundle.reproduction?.sha256,
  });
  const assets = await realpath(join(bundle.project_root, 'assets')).catch(() => null);
  const verifierBytes = await readFile(new URL('../web/debug-panel.js', import.meta.url));
  const workerBytes = await readFile(new URL('./browser/capture-batch-page.mjs', import.meta.url));
  const pageSource = `<!doctype html><meta charset="utf-8">
<style>html,body{margin:0;width:100%;height:100%;overflow:hidden;background:#090f18}
canvas{width:100%;height:100%;display:block}#ui{position:absolute;inset:0;pointer-events:none;overflow:hidden}
.game-ui-element{position:absolute;white-space:pre-wrap;font-family:system-ui,sans-serif;line-height:1.1;border:0;padding:0;margin:0}[hidden]{display:none!important}</style>
<canvas></canvas><div id="ui"></div>
<script>window.captureReady=import('/__batch.js');window.captureReady.catch(()=>{});</script>`;
  const routes = new Map([
    ['/__capture-debug.js', { body: verifierBytes, type: 'text/javascript' }],
    ['/__batch.js', { body: workerBytes, type: 'text/javascript' }],
    ['/__capture.html', { body: pageSource, type: 'text/html' }],
    ['/__bundle.json', { body: bundleBytes, type: 'application/json' }],
  ]);
  signal?.throwIfAborted();
  await mkdir(dirname(output), { recursive: true });
  await mkdir(output); // Never overwrite evidence from an earlier run.
  const staged = await stageVerifiedWeb(publication);
  let browser;
  let server;
  let timeout;
  let stopped;
  const stop = (error) => {
    stopped ??= error;
    // Closing contexts interrupts even a synchronous, long-running Wasm call.
    void browser?.close().catch(() => {});
  };
  const abort = () => stop(signal.reason || new Error('Capture cancelled'));
  signal?.addEventListener('abort', abort, { once: true });
  let nextJob = 0;
  let outputBytes = 0;
  const jobs = new Array(request.jobs.length);
  try {
    timeout = setTimeout(() => stop(new Error('Batch deadline exceeded')), limits.timeoutMs);
    server = await staticServer(staged.root, {
      routes,
      assets,
      verifyAssetHashes: true,
      compression: false, // Loopback: avoid compressing a large Wasm file on the critical path.
    });
    browser = await launchBrowser({ executable, software, handleSignals: false });
    if (stopped || signal?.aborted) throw stopped || signal.reason;
    const setupMs = performance.now() - started;
    async function worker() {
      let context;
      let page;
      let workerJobs = 0;
      try {
        while (nextJob < request.jobs.length) {
          if (stopped) throw stopped;
          const index = nextJob++;
          const job = request.jobs[index];
          // Recycle each eight jobs to bound retained Wasm/GPU/cache high-water marks.
          let initializationMs = 0;
          if (!page || workerJobs % 8 === 0) {
            const initializing = performance.now();
            await context?.close();
            context = await browser.newContext({
              viewport: { width: limits.width, height: limits.height },
              deviceScaleFactor: 1,
            });
            page = await context.newPage();
            await page.goto(`${server.url}/__capture.html`, { waitUntil: 'domcontentloaded' });
            await page.evaluate(() => window.captureReady.then(() => true));
            initializationMs = performance.now() - initializing;
          }
          workerJobs++;
          const jobStarted = performance.now();
          const restoreTimings = await page.evaluate(() => window.batchCapture.restore());
          const restoredAt = performance.now();
          let expected = null;
          let expectedJson = null;
          let expectedHash = null;
          if (job.expected_bundle) {
            const oracle = await boundedJson(
              resolve(dirname(requestPath), job.expected_bundle),
              128 * MIB,
            );
            expected = oracle.value;
            // Do not stringify the parsed oracle: that normalizes -0. Preserve
            // the original JSON representation across the browser boundary.
            expectedJson = oracle.bytes.toString('utf8');
            expectedHash = hash(oracle.bytes);
            validateBundle(expected);
            assert.equal(
              expected.identity.build_id,
              bundle.identity.build_id,
              'Oracle build mismatch',
            );
            assert.equal(expected.mode ?? 'scene', bundle.mode ?? 'scene', 'Oracle mode mismatch');
            assert.equal(
              expected.identity.tick,
              bundle.identity.tick + job.ticks,
              'Oracle tick mismatch',
            );
            assert.ok(expected.snapshot, 'Exact replay oracle requires a full snapshot');
          }
          const oracleReadAt = performance.now();
          let advanceRoundtripMs = 0;
          const frames = [];
          const boundaries = [...new Set([...job.capture_ticks, job.ticks])];
          for (const target of boundaries) {
            const advancing = performance.now();
            await page.evaluate((args) => window.batchCapture.advance(args), {
              target,
              actions: job.actions || [],
            });
            advanceRoundtripMs += performance.now() - advancing;
            if (!job.capture_ticks.includes(target)) continue;
            const frameStarted = performance.now();
            const frame = await page.evaluate(
              (backend) => window.batchCapture.frame(backend),
              limits.backend,
            );
            if (limits.backend !== 'auto')
              assert.equal(
                frame.backend.backend,
                limits.backend === 'webgl' ? 'Gl' : 'BrowserWebGpu',
              );
            const image = await page.screenshot({ timeout: limits.timeoutMs });
            // JS reservations are synchronous, including between concurrent workers.
            assert.ok(
              outputBytes + image.length <= limits.maxOutputBytes,
              'Screenshot output budget exceeded',
            );
            outputBytes += image.length;
            const path = `${job.id}-${target}.png`;
            await writeFile(join(output, path), image, { flag: 'wx' });
            frames.push({
              ...frame,
              relative_tick: target,
              capture_ms: performance.now() - frameStarted,
              image: { path, bytes: image.length, sha256: hash(image) },
            });
          }
          const finishing = performance.now();
          const result = await page.evaluate(
            (oracle) => window.batchCapture.finish(oracle),
            expectedJson,
          );
          const finishedAt = performance.now();
          assert.equal(
            result.tick,
            bundle.identity.tick + job.ticks,
            'Replay did not reach requested tick',
          );
          if (expected)
            await requireExactCaptureValue(
              JSON.parse(result.checkpoint_json),
              bundle.mode === 'session' ? expected.session_save : expected.checkpoint,
              { output, name: `${job.id}-checkpoint`, actualText: result.checkpoint_json },
            );
          const transportBytes = {
            oracle_json: expectedJson === null ? 0 : Buffer.byteLength(expectedJson),
            checkpoint_json:
              result.checkpoint_json === null ? 0 : Buffer.byteLength(result.checkpoint_json),
          };
          delete result.checkpoint_json;
          const comparedAt = performance.now();
          jobs[index] = {
            id: job.id,
            ...result,
            wall_ms: performance.now() - jobStarted,
            initialization_ms: initializationMs,
            transport_bytes: transportBytes,
            timings: {
              restore_roundtrip_ms: restoredAt - jobStarted,
              restore_browser: restoreTimings,
              oracle_read_ms: oracleReadAt - restoredAt,
              advance_roundtrip_ms: advanceRoundtripMs,
              finish_roundtrip_ms: finishedAt - finishing,
              finish_boundary_overhead_ms: finishedAt - finishing - result.finish_timings.total_ms,
              checkpoint_compare_ms: comparedAt - finishedAt,
            },
            verification: expected ? 'exact_snapshot_and_checkpoint' : 'restored_checkpoint_only',
            expected_bundle_sha256: expectedHash,
            frames,
          };
        }
      } catch (error) {
        stop(error);
        throw error;
      } finally {
        await context?.close().catch(() => {});
      }
    }
    const outcomes = await Promise.allSettled(
      Array.from({ length: Math.min(limits.workers, request.jobs.length) }, worker),
    );
    if (stopped) throw stopped;
    for (const outcome of outcomes) if (outcome.status === 'rejected') throw outcome.reason;
    assert.equal(server.integrityErrors.length, 0, 'Asset integrity failure');
    const report = {
      format: 'engine-capture-batch-result',
      version: 1,
      passed: true,
      request_sha256: hash(requestBytes),
      bundle_sha256: hash(bundleBytes),
      worker_sha256: hash(workerBytes),
      verifier_sha256: hash(verifierBytes),
      publication: publicationSummary(publication),
      initial_identity: bundle.identity,
      browser: browser.version(),
      software_forced: software,
      limits,
      setup_ms: setupMs,
      wall_ms: performance.now() - started,
      image_bytes: outputBytes,
      jobs,
      scope:
        'Unpaced fixed ticks; sparse browser GPU/UI captures; audio disabled. Only jobs with an expected bundle prove exact native endpoint parity. PNGs are visual observations, not pixel-parity assertions.',
    };
    await writeFile(join(output, 'batch.json'), JSON.stringify(report, null, 2) + '\n', {
      flag: 'wx',
    });
    return report;
  } finally {
    clearTimeout(timeout);
    signal?.removeEventListener('abort', abort);
    await Promise.allSettled([browser?.close(), server?.close()]);
    await staged.dispose();
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const options = argumentsMap();
  assert.ok(
    options.has('request') && options.has('output'),
    'Usage: node scripts/capture-batch.mjs --request FILE --output NEW_DIRECTORY [--software]',
  );
  const controller = new AbortController();
  const interrupt = () => controller.abort(new Error('Capture interrupted'));
  process.once('SIGINT', interrupt);
  process.once('SIGTERM', interrupt);
  try {
    const report = await runCaptureBatch({
      requestPath: String(options.get('request')),
      output: String(options.get('output')),
      executable: options.get('executable'),
      software: options.has('software'),
      signal: controller.signal,
    });
    console.log(
      JSON.stringify({
        ok: true,
        output: resolve(String(options.get('output'))),
        wall_ms: report.wall_ms,
      }),
    );
  } finally {
    process.removeListener('SIGINT', interrupt);
    process.removeListener('SIGTERM', interrupt);
  }
}
