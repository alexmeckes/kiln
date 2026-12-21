// Replays the pinned campaign through the unchanged standalone player's real RAF
// loop. Logical input injection is benchmark-only; no state mutation bridge ships.
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir, readdir } from 'node:fs/promises';
import { join, resolve, dirname } from 'node:path';
import { createHash } from 'node:crypto';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { cpus, totalmem, platform, release } from 'node:os';
import { evaluateCampaign } from './performance-campaign-metrics.mjs';
import { assessReport } from './performance-campaign-acceptance.mjs';
import {
  installStreamObserver,
  assessStreamFailures,
  observeNetwork,
} from './browser-stream-evidence.mjs';
import {
  staticServer,
  launchBrowser,
  argumentsMap,
  boundedInteger,
} from './performance-browser.mjs';

const exec = promisify(execFile);
const options = argumentsMap();
for (const name of ['export', 'scenario', 'output'])
  assert(options.has(name), `Required --${name}`);
const exported = resolve(String(options.get('export')));
const output = resolve(String(options.get('output')));
const backend = String(options.get('backend') || 'all');
const mode = String(options.get('mode') || 'both');
assert(['all', 'webgpu', 'webgl'].includes(backend));
assert(['both', 'ordinary', 'instrumented'].includes(mode));
const seconds = boundedInteger(options, 'seconds', 120, 10, 600);
const runs = boundedInteger(options, 'runs', 1, 1, 5);
const instrumentedRuns = boundedInteger(options, 'instrumented-runs', 1, 1, 5);
const negativeControl = String(options.get('negative-control') || 'none');
assert(['none', 'half-rate', 'freeze'].includes(negativeControl));
const scenarioPath = resolve(String(options.get('scenario')));
const scenarioBytes = await readFile(scenarioPath);
const scenario = JSON.parse(scenarioBytes);
assert.equal(scenario.mode, 'session');
assert.equal(scenario.actions.length, scenario.ticks);
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const readJson = async (p) => JSON.parse(await readFile(p, 'utf8'));
const manifest = await readJson(join(exported, 'export-manifest.json'));
assert.equal(manifest.package_kind, 'standalone_player');
assert.equal(manifest.entry_kind, 'world');
await mkdir(dirname(output), { recursive: true });
await mkdir(output);
const inventory = {};
async function walk(directory) {
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    assert(!entry.isSymbolicLink());
    const path = join(directory, entry.name);
    if (entry.isDirectory()) await walk(path);
    else if (entry.isFile()) {
      const bytes = await readFile(path);
      inventory[path.slice(exported.length + 1)] = { bytes: bytes.length, sha256: hash(bytes) };
    }
  }
}
await walk(exported);
const reproduction = {};
await mkdir(join(output, 'reproduction'));
for (const path of [
  './performance-campaign.mjs',
  './performance-campaign-probe.mjs',
  './performance-campaign-raf.mjs',
  './performance-campaign-metrics.mjs',
  './performance-campaign-acceptance.mjs',
  './performance-browser.mjs',
  './browser-stream-evidence.mjs',
  '../docs/history/performance-milestone.md',
]) {
  const bytes = await readFile(new URL(path, import.meta.url));
  const name = path.split('/').at(-1);
  await writeFile(join(output, 'reproduction', name), bytes);
  reproduction[name] = { bytes: bytes.length, sha256: hash(bytes) };
}
await writeFile(join(output, 'reproduction', 'campaign.scenario.json'), scenarioBytes);
const processSnapshot = async () => (await exec('ps', ['-Ao', 'pid,ppid,pcpu,comm'])).stdout;
const report = {
  format: 'engine-campaign-performance-v1',
  started_at: new Date().toISOString(),
  scope:
    'Active retained standalone release; logical inputs on real RAF; not a quiet-device, GPU completion or physical scanout measurement',
  workload: { path: scenarioPath, sha256: hash(scenarioBytes), ticks: scenario.ticks },
  export: { path: exported, manifest, inventory },
  reproduction,
  delivery_observer_scope:
    'Actual readers for exact pinned world, manifest and asset payloads are observed. Copying/hashing during startup and subsequent asset loads is included in recorded lifecycle/frame timings; raw transport outcomes remain separate.',
  harness_sha256: hash(await readFile(new URL(import.meta.url))),
  probe_sha256: hash(await readFile(new URL('./performance-campaign-probe.mjs', import.meta.url))),
  protocol_sha256: hash(
    await readFile(new URL('../docs/history/performance-milestone.md', import.meta.url)),
  ),
  machine: {
    cpu: cpus()[0]?.model,
    logical_cpus: cpus().length,
    memory_bytes: totalmem(),
    platform: platform(),
    release: release(),
    power: (await exec('pmset', ['-g', 'batt']).catch(() => ({ stdout: 'unavailable' }))).stdout,
  },
  configuration: {
    seconds,
    runs,
    instrumentedRuns,
    negativeControl,
    backend,
    mode,
    width: 1920,
    canvas_height: 1080,
    dpr: 1,
    warmup_ms: 2000,
    budget: {
      p95_interval_ms: 17,
      max_interval_ms_exclusive: 100,
      fraction_above_33_4_ms_exclusive: 0.01,
      dropped_seconds: 0,
      wasm_bytes: 128 * 1024 * 1024,
      tracked_gpu_bytes: 128 * 1024 * 1024,
    },
  },
  runs: [],
};
const save = () => writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
await save();
const html = (await readFile(join(exported, 'index.html'), 'utf8'))
  .replace('</head>', '<style>body{grid-template-rows:1080px 80px}</style></head>')
  .replace(
    '<script type="module" src="./player.js"></script>',
    '<script type="module" src="./__campaign-start.js"></script>',
  );
assert(html.includes('__campaign-start.js'));
const probeBytes = await readFile(new URL('./performance-campaign-probe.mjs', import.meta.url));
const bootstrap = `import {startCampaignProbe} from './__campaign-probe.js';await startCampaignProbe({...${JSON.stringify({ actions: scenario.actions, activeMs: seconds * 1000, warmupMs: 2000, negativeControl })},instrumented:new URLSearchParams(location.search).get('measure')==='1'});`;
const server = await staticServer(exported, {
  verifyAssetHashes: true,
  routes: new Map([
    [
      '/performance-campaign-raf.mjs',
      {
        body: await readFile(new URL('./performance-campaign-raf.mjs', import.meta.url)),
        type: 'text/javascript',
      },
    ],
    ['/', { body: html, type: 'text/html' }],
    ['/__campaign-start.js', { body: bootstrap, type: 'text/javascript' }],
    ['/__campaign-probe.js', { body: probeBytes, type: 'text/javascript' }],
  ]),
});
// Compression work precedes all browser clocks, like an immutable static host.
for (const path of Object.keys(inventory).filter((p) => /\.(wasm|js|css|json|html)$/.test(p))) {
  const response = await fetch(`${server.url}/${path}`, { headers: { 'Accept-Encoding': 'br' } });
  await response.arrayBuffer();
}
async function control(page, run) {
  const started = Date.now();
  while (Date.now() - started < seconds * 6000 + 120000) {
    const status = await page.evaluate(() => window.campaignProbe?.progress());
    if (run.browser_errors?.length) throw new Error(run.browser_errors.join('\n'));
    run.latest_progress = status;
    if (status) await writeFile(join(output, run.name + '-progress.json'), JSON.stringify(status));
    if (!status?.ready) {
      await page.waitForTimeout(100);
      continue;
    }
    if (status.error) throw new Error(status.error);
    if (status.done) return;
    if (status.saving) {
      await page.evaluate(() => window.campaignProbe.beginOperation('save_restore'));
      await page.locator('#save-slot').fill('performance');
      await page.locator('#save').click();
      await page.waitForFunction(() =>
        document.querySelector('#save-status').textContent.startsWith('Saved'),
      );
      const before = await page.evaluate(() => window.campaignProbe.snapshot());
      await page.locator('#load').click();
      await page.waitForFunction(() =>
        document.querySelector('#save-status').textContent.startsWith('Loaded'),
      );
      const after = await page.evaluate(() => window.campaignProbe.snapshot());
      assert.deepEqual(after, before, 'UI load must restore complete snapshot');
      run.save_snapshot = before;
      await page.evaluate(() => window.campaignProbe.finishSave());
      await page.locator('#pause').click();
    } else if (status.cursor >= scenario.ticks) {
      const snapshot = await page.evaluate(() => {
        window.campaignProbe.beginOperation('campaign_restart');
        return window.campaignProbe.completeCycle();
      });
      assert.equal(snapshot.transition_sequence, 4);
      assert.deepEqual(snapshot.active.resources['signal.progression@1'].clears, {
        district: 1,
        relay_yard: 1,
      });
      await page.locator('#restart').click();
      await page.waitForFunction(
        () =>
          !document.querySelector('#restart').disabled &&
          document.querySelector('#pause').textContent === 'Pause',
      );
      await page.evaluate(() => window.campaignProbe.finishRestart());
    }
    if (await page.locator('#error').isVisible())
      throw new Error(await page.locator('#error').textContent());
    await page.waitForTimeout(100);
  }
  throw new Error('Bounded sustained workload deadline exceeded');
}
try {
  for (const selected of backend === 'all' ? ['webgpu', 'webgl'] : [backend]) {
    for (let index = 0; index < Math.max(runs, instrumentedRuns); index++) {
      for (const selectedMode of mode === 'both' ? ['ordinary', 'instrumented'] : [mode]) {
        if (index >= (selectedMode === 'instrumented' ? instrumentedRuns : runs)) continue;
        const name = `${selected}-${selectedMode}-${index + 1}`;
        const run = {
          name,
          backend: selected,
          mode: selectedMode,
          passed: false,
          processes_before: await processSnapshot(),
          request_failures: [],
          console_errors: [],
        };
        report.runs.push(run);
        await save();
        const browser = await launchBrowser({
          headed: true,
          executable: options.get('executable'),
        });
        let page;
        let streams;
        let network;
        let observing = true;
        const networkStart = server.requests.length;
        try {
          run.browser = browser.version();
          const browserCDP = await browser.newBrowserCDPSession();
          run.gpu = (await browserCDP.send('SystemInfo.getInfo')).gpu;
          const context = await browser.newContext({
            viewport: { width: 1920, height: 1160 },
            deviceScaleFactor: 1,
          });
          page = await context.newPage();
          const expectedPaths = Object.fromEntries(
            Object.entries(inventory)
              .filter(
                ([path]) =>
                  path === 'world.json' ||
                  path === 'export-manifest.json' ||
                  path.startsWith('assets/'),
              )
              .map(([path, entry]) => ['/' + path, entry]),
          );
          streams = await installStreamObserver(page, expectedPaths);
          network = await observeNetwork(page);
          const errors = [];
          run.browser_errors = errors;
          page.on('pageerror', (e) => errors.push(String(e)));
          page.on('requestfailed', (request) => {
            run.request_failures.push({
              url: request.url(),
              error: request.failure()?.errorText ?? null,
              failure: request.failure(),
              phase: observing ? 'observation' : 'owned_teardown',
              at: new Date().toISOString(),
            });
          });
          page.on('console', (message) => {
            if (message.type() === 'error') {
              run.console_errors.push({
                text: message.text(),
                location: message.location(),
                phase: observing ? 'observation' : 'owned_teardown',
                at: new Date().toISOString(),
              });
            }
          });
          const cdp = await context.newCDPSession(page);
          await cdp.send('Performance.enable');
          await cdp.send('Network.enable');
          await cdp.send('Network.setCacheDisabled', { cacheDisabled: true });
          await page.goto(
            `${server.url}/?backend=${selected}${selectedMode === 'instrumented' ? '&measure=1' : ''}`,
            { waitUntil: 'domcontentloaded' },
          );
          await page.bringToFront();
          await page.waitForFunction(() => window.campaignProbe?.progress().ready, null, {
            timeout: 120000,
          });
          const captureStarted = Date.now();
          let startupBodies;
          do {
            startupBodies = await streams.capture();
            if (startupBodies.every((body) => body.done && body.sha256)) break;
            await page.waitForTimeout(10);
          } while (Date.now() - captureStarted < 1000);
          for (const body of startupBodies) {
            const expected = expectedPaths[new URL(body.url).pathname];
            assert(expected, 'Startup reader is not a pinned payload');
            assert.equal(body.status, 200);
            assert.equal(body.done, true, 'Startup reader is still in flight');
            assert.equal(body.readers, 1);
            assert.equal(body.cancelled, false);
            assert.equal(body.overflow, false);
            assert(!body.error && !body.hash_error);
            assert.equal(body.bytes, expected.bytes);
            assert.equal(body.sha256, expected.sha256);
          }
          const startup = await page.evaluate(() => ({
            probe: window.campaignProbe.progress(),
            session: window.enginePlayer.progress().session,
            now_ms: performance.now(),
          }));
          const worldBodies = startupBodies.filter(
            (body) => new URL(body.url).pathname === '/world.json',
          );
          const startupBody = worldBodies[0];
          assert.equal(worldBodies.length, 1, 'Expected exactly one observed startup world fetch');
          assert.equal(startupBody.status, 200);
          assert.equal(startupBody.readers, 1);
          assert.equal(startupBody.done, true);
          assert.equal(startupBody.cancelled, false);
          assert.equal(startupBody.overflow, false);
          assert(!startupBody.error && !startupBody.hash_error);
          assert.equal(startupBody.bytes, inventory['world.json'].bytes);
          assert.equal(startupBody.sha256, inventory['world.json'].sha256);
          assert.equal(startup.session.world_revision, manifest.world_revision);
          assert.equal(
            startup.probe.measurement_started,
            false,
            'Observer settled after measurement',
          );
          assert.equal(
            network.filter((event) => event.event === 'request' && event.url === startupBody.url)
              .length,
            1,
            'Startup world request is ambiguous',
          );
          run.startup_world_delivery = {
            verified: true,
            body: startupBody,
            admitted_world_revision: startup.session.world_revision,
            settled_before_measurement: true,
            settled_at_ms: startup.now_ms,
            capture_wait_wall_ms: Date.now() - captureStarted,
            fetch_to_eof_wall_ms: startupBody.completed_ms - startupBody.started_ms,
            overhead_scope:
              'Reader wrapper copies and hashes startup bytes; included in startup latency. CPU overhead is not isolated. Chunks are released at EOF and digest settles before this record.',
          };
          run.startup_observed_bodies = startupBodies;
          await page.waitForFunction(() => document.querySelector('#canvas').clientHeight === 1080);
          await control(page, run);
          run.metrics = await cdp.send('Performance.getMetrics');
          run.observation = await page.evaluate(() => window.campaignProbe.report());
          run.canvas = await page.locator('#canvas').evaluate((c) => ({
            width: c.width,
            height: c.height,
            css_width: c.clientWidth,
            css_height: c.clientHeight,
          }));
          assert.equal(
            run.observation.backend.backend,
            selected === 'webgpu' ? 'BrowserWebGpu' : 'Gl',
          );
          assert.deepEqual(errors, []);
          assert.equal(run.observation.hidden, false, 'Foreground requirement violated');
          if (negativeControl === 'none')
            assert(run.observation.cycles >= 1, 'Must complete at least one real campaign');
          assert.equal(run.canvas.width, 1920);
          assert.equal(run.canvas.height, 1080);
          Object.assign(run, evaluateCampaign(run.observation));
          if (negativeControl !== 'none') {
            assert(run.observation.negativeControlApplied, 'Negative control did not execute');
            assert.equal(
              run.active_budget_passed,
              false,
              'Negative control escaped performance gate',
            );
            if (negativeControl === 'half-rate')
              assert.equal(run.budget.independent_segments, false);
            if (negativeControl === 'freeze') assert.equal(run.budget.active_stalls, false);
          }
          run.requests = server.requests.slice(networkStart);
          assert(!run.requests.some((r) => r.path.startsWith('/api/')));
          run.consumed_bodies = await streams.capture();
          run.reader_observation = {
            observed_requests: run.consumed_bodies.length,
            observed_bytes: run.consumed_bodies.reduce((sum, body) => sum + body.bytes, 0),
            startup_requests: startupBodies.length,
            startup_bytes: startupBodies.reduce((sum, body) => sum + body.bytes, 0),
            later_requests: run.consumed_bodies.length - startupBodies.length,
            scope:
              'Copies and SHA computations observe only bytes returned by actual application readers; later loads are included in lifecycle and frame timing. Additional observer CPU overhead is not isolated.',
          };
          run.network_events = [...network];
          run.transport = assessStreamFailures({
            events: run.network_events,
            records: run.consumed_bodies,
            expectedPaths,
            failures: run.request_failures,
            origin: new URL(server.url).origin,
          });
          run.transport_events_clean = run.transport.transport_clean;
          assert.deepEqual(run.transport.unexplained, [], 'Unexplained browser delivery failure');
          assert.deepEqual(run.console_errors, [], 'Unexpected browser console error');
          await page.screenshot({ path: join(output, name + '.png') });
          run.passed = true;
        } catch (error) {
          run.error = String(error.stack || error);
          if (page && !run.observation) {
            run.observation = await page
              .evaluate(() => window.campaignProbe?.report())
              .catch(() => null);
          }
          if (page) {
            await page
              .screenshot({ path: join(output, name + '-failure.png'), timeout: 10000 })
              .catch((failure) => (run.failure_capture_error = String(failure)));
          }
        } finally {
          observing = false;
          run.network_events ??= network ? [...network] : [];
          run.consumed_bodies ??= streams ? await streams.capture().catch(() => []) : [];
          run.requests ??= server.requests.slice(networkStart);
          await browser.close();
          run.processes_after = await processSnapshot();
          await save();
        }
        console.error(
          `${name}: ${run.passed ? 'VALID' : 'FAILED'} ${JSON.stringify(run.timing || run.error)}`,
        );
      }
    }
  }
} finally {
  await server.close();
  report.completed_at = new Date().toISOString();
  await save();
}
report.passed = report.runs.every((r) => r.passed);
report.active_pacing_clock_gate_passed =
  negativeControl === 'none' && report.runs.every((r) => r.active_budget_passed === true);
report.performance_gate_scope =
  'Workload validity, complete cohort, active pacing/clock and observed finite memory within declared bounds; inclusive lifecycle stalls remain separate';
report.performance_gate_passed = assessReport(report).overall_passed;
await save();
console.log(JSON.stringify({ passed: report.passed, report: join(output, 'report.json') }));
process.exitCode = report.passed ? 0 : 1;
