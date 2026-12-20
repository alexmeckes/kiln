// Browser half of check-serve-workflow.py; public project service and shipped Studio.
import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { loadavg } from 'node:os';
import { argumentsMap, launchBrowser } from './performance-browser.mjs';

const options = argumentsMap();
for (const key of ['url', 'project', 'output', 'mode', 'multiplier'])
  assert(options.has(key), `Missing --${key}`);
const base = new URL(options.get('url'));
assert(['127.0.0.1', 'localhost', '[::1]'].includes(base.hostname));
const mode = options.get('mode');
assert(['serve', 'dev', 'warm'].includes(mode));
let multiplier = Number(options.get('multiplier'));
assert(Number.isInteger(multiplier) && multiplier > 0 && multiplier < 998);
const output = resolve(options.get('output'));
const sourcePath = resolve(options.get('project'), 'game/src/lib.rs');
await mkdir(output, { recursive: false });
const report = { format: 'engine-serve-browser-v1', passed: false, mode, stages: [] };
const pages = [];
let browser;
let validSource;
const delay = (ms) => new Promise((done) => setTimeout(done, ms));
const epochMilliseconds = () => performance.timeOrigin + performance.now();
async function status() {
  const response = await fetch(new URL('/api/reload', base), { signal: AbortSignal.timeout(5000) });
  const body = await response.json();
  assert(response.ok && body.ok, 'Service build status failed');
  return body.result;
}
async function waitStatus(predicate) {
  const deadline = Date.now() + 240000;
  let last;
  while (Date.now() < deadline) {
    try {
      last = await status();
      if (predicate(last)) return last;
    } catch {
      // dev replaces its direct HTTP child after a successful publication.
    }
    await delay(250);
  }
  throw new Error(`Build status timeout: ${JSON.stringify(last)}`);
}
async function observe(label, selected, expected) {
  const stage = { label, build_id: selected.build_id, status: selected.status, backends: [] };
  report.stages.push(stage);
  for (const entry of pages) {
    const { page, backend, errors } = entry;
    await page.waitForFunction(
      (build) => {
        const value = window.engineStudio?.progress();
        return value?.ready && value.loaded_build_id === build && value.submitted_frames > 0;
      },
      selected.build_id,
      { timeout: 120000 },
    );
    const before = await page.evaluate(() => engineStudio.progress());
    assert.equal(before.application_identity, selected.identities.simulation);
    assert.equal(before.asset_error, false);
    const renderer = await page.evaluate(() => engineStudio.capabilities().renderer);
    assert.equal(renderer.backend, backend === 'webgl' ? 'Gl' : 'BrowserWebGpu');
    // Start the actual registered game, then pause through the existing stepping hook.
    await page.locator('#play-button').click();
    await page.waitForFunction(() => engineStudio.progress().playing);
    const state = await page.evaluate(() => engineStudio.actionStep(60, { advance: 1 }));
    const counters = Object.values(state.scene.entities)
      .map((entity) => entity.components['my_game.counter@1'])
      .filter(Boolean);
    assert.equal(counters.length, 1);
    assert(
      Math.abs(counters[0].value - expected) < 0.01,
      'Loaded factory has wrong counter behavior',
    );
    await page.waitForFunction(
      (frames) => engineStudio.progress().submitted_frames > frames,
      before.submitted_frames,
    );
    const row = {
      backend,
      progress: await page.evaluate(() => engineStudio.progress()),
      renderer,
      expected_counter: expected,
      actual_counter: counters[0].value,
      errors: [...errors],
    };
    await writeFile(
      resolve(output, `${label}-${backend}-state.json`),
      JSON.stringify(state, null, 2) + '\n',
    );
    await page.screenshot({ path: resolve(output, `${label}-${backend}.png`) });
    assert.deepEqual(errors, []);
    stage.backends.push(row);
  }
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}

async function warmEdits(initial) {
  const samples = Number(options.get('samples'));
  assert(Number.isInteger(samples) && samples >= 1 && samples <= 10);
  report.warm_samples = [];
  for (let index = 0; index < samples; index++) {
    const source = await readFile(sourcePath, 'utf8');
    const expression = /counter\.speed \* (?:(\d+)\.0 \* )?context\.input/g;
    const matches = [...source.matchAll(expression)];
    assert.equal(matches.length, 1);
    assert.equal(Number(matches[0][1] || 1), multiplier);
    validSource = source.replace(expression, `counter.speed * ${multiplier + 1}.0 * context.input`);
    const began = performance.now();
    const sample = {
      index,
      previous_build_id: initial.build_id,
      edit_started_at_unix_ms: epochMilliseconds(),
      expected_counter: multiplier + 1,
      load_average_before_1_5_15m: loadavg(),
      passed: false,
      backends: [],
    };
    // Retain attempted samples and partial observations if a later wait fails.
    report.warm_samples.push(sample);
    // Only shipped Studio polls the service during this interval. Extra observer
    // status requests would hash project sources and perturb the measured path.
    const observations = pages.map(async ({ page, backend, events }) => {
      await page.waitForFunction(
        (previous) => {
          const value = window.engineStudio?.progress();
          return value?.ready && value.loaded_build_id !== previous && value.submitted_frames > 0;
        },
        initial.build_id,
        { timeout: 120000, polling: 50 },
      );
      const observed = performance.now();
      const progress = await page.evaluate(() => engineStudio.progress());
      const row = {
        backend,
        progress,
        edit_to_first_matching_observation_seconds: (observed - began) / 1000,
        observed_at_unix_ms: performance.timeOrigin + observed,
        browser_first_submission_at_unix_ms:
          progress.browser_time_origin_ms + progress.first_submitted_at_ms,
        browser_navigation_to_submission_seconds: progress.first_submitted_at_ms / 1000,
        studio_events: events.filter(
          (event) => event.observed_at_unix_ms >= sample.edit_started_at_unix_ms,
        ),
      };
      sample.backends.push(row);
      return row;
    });
    await writeFile(sourcePath, validSource);
    sample.edit_write_completed_at_unix_ms = epochMilliseconds();
    sample.backends = await Promise.all(observations);
    sample.edit_to_both_first_matching_observations_seconds = (performance.now() - began) / 1000;
    assert.equal(
      sample.backends[0].progress.loaded_build_id,
      sample.backends[1].progress.loaded_build_id,
    );
    for (const row of sample.backends) {
      assert.notEqual(row.progress.application_identity, initial.identities.simulation);
      assert.equal(row.progress.asset_error, false);
      row.edit_to_browser_first_submission_seconds =
        (row.browser_first_submission_at_unix_ms - sample.edit_started_at_unix_ms) / 1000;
      row.observation_lag_after_browser_submission_seconds =
        (row.observed_at_unix_ms - row.browser_first_submission_at_unix_ms) / 1000;
    }
    // Publication/factory checks, clicks, state dumps and screenshots follow the
    // timed first-frame endpoint. They cannot inflate the feedback measurement.
    const selected = await status();
    assert.equal(selected.status, 'ready');
    assert.equal(selected.stale, false);
    assert.equal(selected.build_id, sample.backends[0].progress.loaded_build_id);
    await observe(`warm-${index + 1}`, selected, multiplier + 1);
    sample.verification_completed_at_unix_ms = epochMilliseconds();
    sample.load_average_after_1_5_15m = loadavg();
    sample.passed = true;
    await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
    initial = selected;
    multiplier++;
  }
  return initial;
}
try {
  let initial = await waitStatus((value) => value.status === 'ready' && !value.stale);
  browser = await launchBrowser();
  report.browser_version = browser.version();
  for (const backend of ['webgl', 'webgpu']) {
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();
    const errors = [];
    const events = [];
    page.on('pageerror', (error) => errors.push(error.message));
    page.on('framenavigated', (frame) => {
      if (frame === page.mainFrame())
        events.push({
          kind: 'navigation',
          observed_at_unix_ms: epochMilliseconds(),
          url: frame.url(),
        });
    });
    page.on('response', async (response) => {
      if (new URL(response.url()).pathname !== '/api/reload') return;
      const observed = epochMilliseconds();
      try {
        const body = await response.json();
        events.push({
          kind: 'studio-build-status',
          observed_at_unix_ms: observed,
          request_timing: response.request().timing(),
          status: body.result?.status,
          build_id: body.result?.build_id,
        });
      } catch {
        /* dev may replace its service during a response. */
      }
    });
    pages.push({ page, context, backend, errors, events });
    const url = new URL(base);
    url.searchParams.set('backend', backend);
    await page.goto(url.href, { waitUntil: 'domcontentloaded', timeout: 120000 });
  }
  await observe('initial', initial, multiplier);
  if (mode === 'warm') initial = await warmEdits(initial);
  if (mode === 'dev' || mode === 'warm') {
    const original = await readFile(sourcePath, 'utf8');
    const matches = [...original.matchAll(/counter\.speed \* (?:(\d+)\.0 \* )?context\.input/g)];
    assert.equal(matches.length, 1, 'Expected one counter multiplier');
    assert.equal(Number(matches[0][1] || 1), multiplier);
    const expression = matches[0][0];
    validSource = original.replace(
      expression,
      `counter.speed * ${multiplier + 1}.0 * context.input`,
    );
    const editBegan = performance.now();
    await writeFile(sourcePath, validSource);
    const edited = await waitStatus(
      (value) => value.status === 'ready' && !value.stale && value.build_id !== initial.build_id,
    );
    assert.notEqual(edited.identities.simulation, initial.identities.simulation);
    await observe('edited', edited, multiplier + 1);
    report.edit_to_both_observed_frames_and_behavior_seconds =
      (performance.now() - editBegan) / 1000;
    const prior = await Promise.all(
      pages.map(({ page }) => page.evaluate(() => engineStudio.progress())),
    );
    await writeFile(
      sourcePath,
      validSource + '\ncompile_error!("intentional serve workflow failure");\n',
    );
    const failed = await waitStatus((value) => value.status === 'failed');
    assert.equal(failed.build_id, edited.build_id, 'Failed compile replaced last-good selection');
    assert.equal(failed.identities.simulation, edited.identities.simulation);
    const failure = { label: 'compiler-failure', selected_status: failed, backends: [] };
    report.stages.push(failure);
    for (let index = 0; index < pages.length; index++) {
      const { page, backend, errors } = pages[index];
      await page.waitForFunction(
        () => document.querySelector('#build-status')?.dataset.status === 'failed',
      );
      await page.waitForFunction(
        (frames) => engineStudio.progress().submitted_frames > frames,
        prior[index].submitted_frames,
      );
      const progress = await page.evaluate(() => engineStudio.progress());
      assert.equal(progress.loaded_build_id, edited.build_id);
      assert.equal(progress.application_identity, edited.identities.simulation);
      assert.equal(progress.asset_error, false);
      const state = await page.evaluate(() => engineStudio.actionStep(60, { advance: 1 }));
      const counter = Object.values(state.scene.entities).find(
        (entity) => entity.components['my_game.counter@1'],
      ).components['my_game.counter@1'];
      assert(
        Math.abs(counter.value - 2 * (multiplier + 1)) < 0.02,
        'Live last-good factory stopped or changed',
      );
      assert.deepEqual(errors, []);
      await page.screenshot({ path: resolve(output, `compiler-failure-${backend}.png`) });
      failure.backends.push({ backend, progress, counter: counter.value, errors: [...errors] });
    }
    validSource = original.replace(
      expression,
      `counter.speed * ${multiplier + 2}.0 * context.input`,
    );
    const recoveryBegan = performance.now();
    await writeFile(sourcePath, validSource);
    const recovered = await waitStatus(
      (value) => value.status === 'ready' && !value.stale && value.build_id !== edited.build_id,
    );
    assert.notEqual(recovered.identities.simulation, edited.identities.simulation);
    await observe('recovered', recovered, multiplier + 2);
    report.recovery_to_both_observed_frames_and_behavior_seconds =
      (performance.now() - recoveryBegan) / 1000;
    report.final_status = await status();
    assert.equal(report.final_status.build_id, recovered.build_id);
    assert.equal(report.final_status.stale, false);
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
} finally {
  // A failed probe must leave authored fixture source compilable for inspection.
  if (validSource) await writeFile(sourcePath, validSource);
  await browser?.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
