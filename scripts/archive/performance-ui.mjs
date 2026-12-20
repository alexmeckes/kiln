// Component diagnostic only: real retained Wasm and shared DOM host, no renderer,
// gameplay frame loop, authored writes, asset imports or production-module edits.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve, join, dirname } from 'node:path';
import { cpus, totalmem, platform, release } from 'node:os';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { staticServer, launchBrowser, argumentsMap, distribution } from './performance-browser.mjs';

const options = argumentsMap();
for (const key of ['export', 'output']) assert(options.has(key), `Required --${key}`);
const exported = resolve(String(options.get('export')));
const output = resolve(String(options.get('output')));
const reference = options.has('reference') ? resolve(String(options.get('reference'))) : null;
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const json = async (path) => JSON.parse(await readFile(path, 'utf8'));
const manifestBytes = await readFile(join(exported, 'export-manifest.json'));
const manifest = JSON.parse(manifestBytes);
assert.equal(manifest.entry_kind, 'world');
const payloads = {};
for (const entry of manifest.payloads) {
  const bytes = await readFile(join(exported, entry.path));
  assert.equal(hash(bytes), entry.sha256);
  assert.equal(bytes.length, entry.bytes);
  payloads[entry.path] = { bytes: bytes.length, sha256: hash(bytes) };
}
const world = await json(join(exported, manifest.entry_world));
const scenes = Object.values(world.scenes).sort((left, right) => left.id.localeCompare(right.id));
assert.equal(scenes.length, 3, 'This fixed workload is the three-scene Signal Run export');
const viewports = [
  [1920, 1080],
  [320, 568],
  [740, 390],
];
const configuration = { batches: 30, calls_per_batch: 100, warmup_calls: 100, mutation_calls: 50 };
await mkdir(dirname(output), { recursive: true });
await mkdir(output);
await mkdir(join(output, 'reproduction'));
const reproduction = {};
for (const path of [
  './performance-ui.mjs',
  './performance-ui-probe.mjs',
  './performance-browser.mjs',
]) {
  const bytes = await readFile(new URL(path, import.meta.url));
  const name = path.split('/').at(-1);
  await writeFile(join(output, 'reproduction', name), bytes);
  reproduction[name] = hash(bytes);
}
const expected = reference ? await json(join(reference, 'report.json')) : null;
if (expected) {
  assert.equal(expected.passed, true, 'Reference must be a complete valid diagnostic');
  assert.deepEqual(expected.configuration, configuration);
  assert.deepEqual(
    expected.reproduction,
    reproduction,
    'Before/after must use the identical harness',
  );
  assert.equal(expected.world_revision, manifest.world_revision);
}
const exec = promisify(execFile);
const processSnapshot = async () =>
  (await exec('ps', ['-Ao', 'pid,ppid,pcpu,comm'], { timeout: 10000 })).stdout;
const report = {
  format: 'engine-ui-component-performance-v1',
  started_at: new Date().toISOString(),
  passed: false,
  scope:
    'Batched static UI/layout/control/device-query and DOM-application component costs. No GPU/frame-rate/mobile performance claim. Mutation observation is untimed; input/resize/scroll checks are untimed.',
  configuration,
  viewports,
  reproduction,
  export: exported,
  manifest_sha256: hash(manifestBytes),
  build: manifest.application_build,
  world_revision: manifest.world_revision,
  payloads,
  reference: reference
    ? { path: reference, report_sha256: hash(await readFile(join(reference, 'report.json'))) }
    : null,
  machine: {
    cpu: cpus()[0]?.model,
    logical_cpus: cpus().length,
    memory_bytes: totalmem(),
    platform: platform(),
    release: release(),
  },
  processes_before: await processSnapshot(),
  cases: [],
};
const persist = () =>
  writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
await persist();
const html = `<!doctype html><meta charset="utf-8"><title>UI component diagnostic</title>
<link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css">
<style>html,body{margin:0;width:100%;height:100%;overflow:hidden}body{display:block}</style>
<canvas id="canvas"></canvas><div id="game-ui"></div>
<script type="module" src="/__ui-probe.mjs"></script>`;
const server = await staticServer(exported, {
  routes: new Map([
    ['/', { body: html, type: 'text/html' }],
    [
      '/__ui-probe.mjs',
      {
        body: await readFile(new URL('./performance-ui-probe.mjs', import.meta.url)),
        type: 'text/javascript',
      },
    ],
  ]),
});
let browser;
try {
  browser = await launchBrowser({ headed: true, executable: options.get('executable') });
  report.browser = browser.version();
  if (expected) assert.equal(report.browser, expected.browser, 'Browser version changed');
  for (const scene of scenes)
    for (const viewport of viewports) {
      const name = `${scene.id}-${viewport.join('x')}`;
      const entry = {
        name,
        scene: scene.id,
        scene_sha256: hash(JSON.stringify(scene)),
        viewport,
        passed: false,
        errors: [],
        request_failures: [],
      };
      report.cases.push(entry);
      const context = await browser.newContext({
        viewport: { width: viewport[0], height: viewport[1] },
        deviceScaleFactor: 1,
      });
      const page = await context.newPage();
      page.on('pageerror', (error) => entry.errors.push(String(error)));
      page.on('console', (message) => {
        if (message.type() === 'error') entry.errors.push(message.text());
      });
      page.on('requestfailed', (request) =>
        entry.request_failures.push({ url: request.url(), failure: request.failure() }),
      );
      let caseTimer;
      try {
        await page.goto(server.url, { waitUntil: 'networkidle' });
        await page.waitForFunction(() => Boolean(window.uiProbe), null, { timeout: 120000 });
        const result = await Promise.race([
          page.evaluate((input) => window.uiProbe.run(input), { scene, viewport, configuration }),
          new Promise((_, reject) => {
            caseTimer = setTimeout(
              () => reject(new Error('Component case exceeded 180 seconds')),
              180000,
            );
            caseTimer.unref();
          }),
        ]);
        const exactFile = name + '.exact.json';
        const exactBytes = JSON.stringify(result.exact, null, 2) + '\n';
        await writeFile(join(output, exactFile), exactBytes);
        entry.exact = { path: exactFile, sha256: hash(exactBytes) };
        entry.timer_resolution_ms = result.timer_resolution_ms;
        entry.timings = Object.fromEntries(
          Object.entries(result.timings).map(([key, value]) => [
            key,
            {
              ...value,
              batch_duration: distribution(value.batch_ms),
              batch_average_per_call_ms: distribution(
                value.batch_ms.map((duration) => duration / value.calls_per_batch),
              ),
              scope:
                'Distribution of batch averages; not individual call-tail latency. No DOM mutation observer active during these timings.',
            },
          ]),
        );
        entry.timing_scope = result.timing_scope;
        entry.mutations = result.mutations;
        entry.counts = result.counts;
        // Preserve every observed sample even if the correctness gate rejects it.
        assert.deepEqual(entry.errors, []);
        assert.deepEqual(entry.request_failures, []);
        if (expected) {
          const before = expected.cases.find((item) => item.name === name);
          assert(before?.passed, 'Missing valid reference case');
          assert.equal(before.scene_sha256, entry.scene_sha256);
          const referenceBytes = await readFile(join(reference, before.exact.path));
          assert.equal(hash(referenceBytes), before.exact.sha256);
          assert.deepEqual(
            result.exact,
            JSON.parse(referenceBytes),
            'Complete state/layout/action/DOM outputs differ across builds',
          );
        }
        entry.passed = result.passed;
      } catch (error) {
        entry.error = String(error.stack || error);
        await page.screenshot({ path: join(output, name + '-failure.png') }).catch(() => {});
      } finally {
        clearTimeout(caseTimer);
        await context.close();
        await persist();
      }
      console.error(`${name}: ${entry.passed ? 'PASS' : 'FAIL'}`);
    }
  report.passed = report.cases.length === 9 && report.cases.every((entry) => entry.passed);
} finally {
  if (browser) await browser.close();
  await server.close();
  report.processes_after = await processSnapshot();
  report.completed_at = new Date().toISOString();
  await persist();
}
console.log(JSON.stringify({ passed: report.passed, output }));
if (!report.passed) process.exitCode = 1;
