// Measure a named exported workload in real Chromium. No device emulation or
// throttling is presented as evidence about physical phones/tablets.
import { readFile, writeFile, mkdir, readdir, stat } from 'node:fs/promises';
import { resolve, dirname, join } from 'node:path';
import { cpus, platform, release, totalmem } from 'node:os';
import { gzipSync, brotliCompressSync, constants } from 'node:zlib';
import assert from 'node:assert/strict';
import {
  staticServer,
  launchBrowser,
  argumentsMap,
  boundedInteger,
  distribution,
  withTimeout,
} from './browser/performance-browser.mjs';

const options = argumentsMap();
if (!options.has('export') || !options.has('name'))
  throw new Error(
    'Usage: node scripts/performance-player.mjs --export DIR --name WORKLOAD --output REPORT.json [--backend webgl|webgpu|auto] [--software]',
  );
const directory = resolve(String(options.get('export')));
const output = resolve(String(options.get('output') || 'test-results/performance/player.json'));
const backend = String(options.get('backend') || 'webgl');
assert.ok(['webgl', 'webgpu', 'auto'].includes(backend));
const runs = boundedInteger(options, 'runs', 3, 1, 20);
const warmup = boundedInteger(options, 'warmup', 120, 0, 1800);
const frames = boundedInteger(options, 'frames', 600, 30, 3600);
const width = boundedInteger(options, 'width', 1280, 320, 4096);
const height = boundedInteger(options, 'height', 720, 240, 2160);
const manifest = JSON.parse(await readFile(join(directory, 'export-manifest.json'), 'utf8'));
assert.equal(manifest.package_kind, 'standalone_player');
assert.equal(manifest.studio_included, false);
const files = [];
async function inventory(folder) {
  for (const item of await readdir(folder, { withFileTypes: true })) {
    const path = join(folder, item.name);
    assert.ok(!item.isSymbolicLink(), 'Export must not contain symlinks');
    if (item.isDirectory()) await inventory(path);
    else if (item.isFile()) {
      const bytes = await readFile(path);
      files.push({
        path: path.slice(directory.length + 1),
        raw_bytes: bytes.length,
        gzip_bytes: gzipSync(bytes, { level: 9 }).length,
        brotli_bytes: brotliCompressSync(bytes, { params: { [constants.BROTLI_PARAM_QUALITY]: 5 } })
          .length,
      });
    }
  }
}
await inventory(directory);
assert.ok(
  !files.some(
    (file) => ['app.js', 'style.css'].includes(file.path) || file.path.startsWith('api/'),
  ),
  'Studio payload leaked into the player',
);
await mkdir(dirname(output), { recursive: true });
const server = await staticServer(directory);
// Production servers normally precompress immutable payloads. Prepare this
// loopback server's compression cache before starting the browser clock.
await Promise.all(
  files
    .filter((file) => /\.(wasm|js|css|json|html)$/.test(file.path))
    .map(async (file) => {
      const path = file.path === 'index.html' ? '/' : '/' + file.path;
      const response = await fetch(server.url + path, { headers: { 'Accept-Encoding': 'br' } });
      assert.equal(response.status, 200);
      await response.arrayBuffer();
    }),
);
const results = [];
try {
  for (let run = 0; run < runs; run++) {
    const browser = await launchBrowser({
      executable: options.get('executable'),
      software: options.has('software'),
      headed: options.has('headed'),
      args:
        options.has('software') && backend === 'webgpu'
          ? [
              '--enable-unsafe-webgpu',
              '--use-webgpu-adapter=swiftshader',
              // Without Vulkan, Chromium on Linux cannot create the canvas image, so
              // the browser drops the GPU device after a few frames.
              ...(process.platform === 'linux'
                ? ['--enable-features=Vulkan', '--use-vulkan=swiftshader']
                : []),
            ]
          : [],
    });
    try {
      const context = await browser.newContext({
        viewport: { width, height },
        deviceScaleFactor: 1,
      });
      const page = await context.newPage();
      const errors = [];
      let rejectStartup;
      const startupFault = new Promise((_, reject) => {
        rejectStartup = reject;
      });
      startupFault.catch(() => {});
      page.on('pageerror', (error) => {
        errors.push(error.message);
        rejectStartup(new Error(`Player startup failed with page error: ${error.message}`));
      });
      const cdp = await context.newCDPSession(page);
      await cdp.send('Performance.enable');
      const requestStart = server.requests.length;
      await page.goto(`${server.url}/?backend=${backend}&measure=1`, {
        waitUntil: 'domcontentloaded',
      });
      const ready = await withTimeout(
        Promise.race([page.evaluate(() => window.enginePlayer.ready), startupFault]),
        120000,
        'Player startup',
      );
      // A stopped game never reaches the frame count, so report its error at once.
      const stopped = await page.waitForFunction(
        (count) => {
          const error = document.querySelector('#error');
          if (error?.checkVisibility()) return error.textContent || 'unknown error';
          return window.enginePlayer.progress().frames >= count && 'running';
        },
        warmup,
        { timeout: 120000 },
      );
      assert.equal(await stopped.jsonValue(), 'running', 'Player stopped during warmup');
      const before = await cdp.send('Performance.getMetrics');
      // Only a hang guard: shared CI CPUs can need over three minutes for software frames.
      await page
        .waitForFunction(
          (count) => window.enginePlayer.progress().frames >= count,
          warmup + frames,
          { timeout: 360000 },
        )
        .catch(async (error) => {
          const progress = await withTimeout(
            page.evaluate(() => window.enginePlayer.progress()),
            10000,
            'Player progress',
          ).catch(String);
          throw new Error(
            `Player drew too few of ${warmup + frames} frames: ${JSON.stringify(progress)}`,
            { cause: error },
          );
        });
      const report = await page.evaluate(() => window.enginePlayer.report());
      const state = await page.evaluate(() => window.enginePlayer.snapshot());
      const canvas = await page.locator('#canvas').evaluate((element) => ({
        width: element.width,
        height: element.height,
        css_width: element.clientWidth,
        css_height: element.clientHeight,
      }));
      const after = await cdp.send('Performance.getMetrics');
      const browserSession = await browser.newBrowserCDPSession();
      const gpu = await browserSession
        .send('SystemInfo.getInfo')
        .then((value) => value.gpu)
        .catch(() => null);
      assert.deepEqual(errors, [], 'Player raised a browser exception');
      assert.equal(
        await page.locator('#error').isVisible(),
        false,
        'Player reported a runtime failure',
      );
      assert.ok(report.tick > 0 && report.frames >= warmup + frames, 'Player did not advance');
      if (backend === 'webgl') assert.equal(report.backend.backend, 'Gl');
      if (backend === 'webgpu') assert.equal(report.backend.backend, 'BrowserWebGpu');
      const network = server.requests.slice(requestStart);
      assert.ok(
        !network.some((entry) => entry.path.startsWith('/api/') || entry.path.includes('app.js')),
        'Player contacted a development route',
      );
      assert.ok(
        !network.some((entry) => entry.status !== 200 && entry.path !== '/favicon.ico'),
        JSON.stringify(network),
      );
      const samples = report.samples.slice(warmup, warmup + frames);
      assert.equal(samples.length, frames);
      const screenshot = output.replace(/\.json$/, '') + `-run${run + 1}.png`;
      await page.screenshot({ path: screenshot });
      results.push({
        run: run + 1,
        ready,
        browser: browser.version(),
        renderer: report.backend,
        canvas,
        gpu,
        startup_ms: report.marks,
        timing_ms: Object.fromEntries(
          [
            'interval_ms',
            'simulation_ms',
            'host_query_ms',
            'host_update_ms',
            'render_submit_ms',
            'total_cpu_ms',
          ].map((name) => [name, distribution(samples.map((frame) => frame[name]))]),
        ),
        frame_samples_ms: samples,
        slow_intervals: {
          over_16_67_ms: samples.filter((frame) => frame.interval_ms > 1000 / 60).length,
          over_33_33_ms: samples.filter((frame) => frame.interval_ms > 1000 / 30).length,
        },
        memory: {
          wasm_linear_memory_bytes: report.wasm_linear_memory_bytes,
          chromium_before: before.metrics,
          chromium_after: after.metrics,
        },
        network,
        transferred_body_bytes: network.reduce((sum, entry) => sum + (entry.body_bytes || 0), 0),
        resource_timing: report.resources,
        frames: report.frames,
        tick: report.tick,
        dropped_seconds: report.dropped_seconds,
        state_hash: state.state_hash,
        build_id: report.build_id,
        scene_revision: report.scene_revision,
        screenshot,
      });
      await context.close();
      console.error(
        `${options.get('name')}: browser sample ${run + 1}/${runs} complete (${report.backend.backend})`,
      );
    } finally {
      await browser.close();
    }
  }
} finally {
  await server.close();
}
const report = {
  format: 'engine-performance-report',
  version: 1,
  measured_at: new Date().toISOString(),
  workload: String(options.get('name')),
  machine: {
    platform: platform(),
    release: release(),
    cpu_model: cpus()[0]?.model,
    logical_cpus: cpus().length,
    physical_memory_bytes: totalmem(),
  },
  method: {
    runs,
    warmup_frames: warmup,
    measured_frames_per_run: frames,
    viewport: { width, height },
    device_pixel_ratio: 1,
    requested_backend: backend,
    software_forced: options.has('software'),
    browser_mode: options.has('headed') ? 'headed' : 'headless',
    network:
      'loopback static server; Brotli quality5 precompressed before browser launch; no-store; new browser process/context per run; shared OS/GPU driver caches are not evicted',
    inputs: 'idle named workload; no synthetic actions',
    frame_timing: 'CPU instrumentation and RAF intervals; render_submit_ms excludes GPU execution',
    startup:
      'milliseconds from browser navigation time origin; first_frame_submitted ends at draw submission, not display scanout',
    memory:
      'Wasm linear-memory pages plus Chromium JS/CDP metrics; not physical browser process or GPU residency',
    package_sizes:
      'raw/gzip9/Brotli5 file sizes, including duplicate asset aliases; actual requested transfer is separate',
    claims: 'Local machine only. No mobile, network latency, battery, or physical-device claim.',
  },
  manifest,
  package: {
    files,
    raw_bytes: files.reduce((sum, file) => sum + file.raw_bytes, 0),
    gzip_bytes: files.reduce((sum, file) => sum + file.gzip_bytes, 0),
    brotli_bytes: files.reduce((sum, file) => sum + file.brotli_bytes, 0),
  },
  results,
  summary: {
    first_frame_submitted_ms: distribution(
      results.map((run) => run.startup_ms.first_frame_submitted),
    ),
    transferred_body_bytes: distribution(results.map((run) => run.transferred_body_bytes)),
    cpu_frame_p95_ms: distribution(results.map((run) => run.timing_ms.total_cpu_ms.p95)),
    raf_interval_p95_ms: distribution(results.map((run) => run.timing_ms.interval_ms.p95)),
  },
};
await writeFile(output, JSON.stringify(report, null, 2) + '\n');
console.log(
  JSON.stringify({ ok: true, output, workload: report.workload, summary: report.summary }, null, 2),
);
