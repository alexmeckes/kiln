// Observe the first Studio draw of an already-published dev build. No compile/export.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { argumentsMap, boundedInteger, launchBrowser } from './performance-browser.mjs';

const options = argumentsMap();
for (const name of ['url', 'build-id', 'output'])
  assert(
    typeof options.get(name) === 'string',
    'Expected --url URL --build-id ID --output NEW_DIR',
  );
const output = resolve(options.get('output'));
await mkdir(output, { recursive: false });
const base = new URL(options.get('url'));
assert(['127.0.0.1', 'localhost', '[::1]'].includes(base.hostname), 'Use a local project service');
const build = options.get('build-id');
assert(/^[a-f0-9]{64}$/.test(build), 'Expected a published build ID');
const timeout = boundedInteger(options, 'timeout-ms', 120000, 1, 3600000);
const requested = options.get('backend') || 'both';
assert(['both', 'webgl', 'webgpu'].includes(requested), 'Expected both, webgl or webgpu');
const report = {
  format: 'engine-first-run-browser-v1',
  passed: false,
  build_id: build,
  scope:
    'Fresh browser contexts; navigation to first submitted Studio frame of an existing dev publication. No compile, GPU completion, displayed-frame, physical OS input or audible-output claim.',
  backends: [],
};
let browser;
try {
  const selectionResponse = await fetch(new URL('/api/reload', base));
  const selection = await selectionResponse.json();
  assert(selectionResponse.ok && selection.ok, 'Local service did not return build status');
  assert.equal(selection.result.build_id, build);
  assert.equal(selection.result.stale, false);
  report.selected_publication = {
    build_id: selection.result.build_id,
    source_hash: selection.result.source_hash,
    simulation_identity: selection.result.identities.simulation,
  };
  browser = await launchBrowser();
  report.browser_version = browser.version();
  for (const backend of requested === 'both' ? ['webgl', 'webgpu'] : [requested]) {
    const row = { backend, passed: false, errors: [] };
    report.backends.push(row);
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    try {
      const page = await context.newPage();
      page.on('pageerror', (error) => row.errors.push(error.message));
      page.on('response', (response) => {
        if (response.status() >= 400 && !response.url().endsWith('/favicon.ico'))
          row.errors.push(`HTTP ${response.status()} ${response.url()}`);
      });
      const url = new URL(base);
      url.searchParams.set('backend', backend);
      const began = performance.now();
      await page.goto(url.href, { waitUntil: 'domcontentloaded', timeout });
      await page.waitForFunction(
        (expected) => {
          const value = window.engineStudio?.progress();
          return value?.ready && value.loaded_build_id === expected && value.submitted_frames > 0;
        },
        build,
        { timeout },
      );
      row.navigation_to_observed_first_frame_seconds = (performance.now() - began) / 1000;
      row.progress = await page.evaluate(() => engineStudio.progress());
      row.renderer = await page.evaluate(() => engineStudio.capabilities().renderer);
      assert.equal(row.progress.loaded_build_id, build);
      assert.equal(
        row.progress.application_identity,
        report.selected_publication.simulation_identity,
      );
      // The first draw can precede Studio's asynchronous build-status polling.
      // The executing script stamp and separate service observation are ready.
      if (row.progress.build) assert.equal(row.progress.build.build_id, build);
      assert.equal(row.progress.asset_error, false);
      assert.equal(row.renderer.backend, backend === 'webgl' ? 'Gl' : 'BrowserWebGpu');
      assert(row.progress.first_submitted_at_ms > 0);
      row.browser_navigation_to_first_submission_seconds =
        row.progress.first_submitted_at_ms / 1000;
      await page.screenshot({ path: resolve(output, `${backend}-first-frame.png`) });
      assert.deepEqual(row.errors, []);
      row.passed = true;
    } catch (error) {
      row.error = String(error);
    } finally {
      await context.close();
    }
  }
  report.passed = report.backends.every((row) => row.passed);
} catch (error) {
  report.error = String(error);
} finally {
  await browser?.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
