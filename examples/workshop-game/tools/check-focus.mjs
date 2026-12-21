// Real input and IndexedDB continuation against a current development Studio.
// This deliberately avoids a release export; it is not packaged-player acceptance.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser } from '../../../scripts/browser/performance-browser.mjs';
import { checkLayout, uiPolicy } from '../../../scripts/dev/ui-checks.mjs';

const STATE = 'workshop.state@1';
const TARGET = '10000000-0000-4000-8000-000000000011';
const BUTTON = '10000000-0000-4000-8000-000000000107';
const HUD = '10000000-0000-4000-8000-000000000108';
const options = argumentsMap();
for (const key of ['url', 'build-id', 'output'])
  assert.equal(typeof options.get(key), 'string', `Required --${key}`);
const base = new URL(options.get('url'));
assert(['localhost', '127.0.0.1', '[::1]'].includes(base.hostname), 'Use a local service');
const build = options.get('build-id');
assert.match(build, /^[a-f0-9]{64}$/);
const output = resolve(options.get('output'));
await mkdir(output, { recursive: false });
const report = {
  passed: false,
  build_id: build,
  scope:
    'Development Studio: real keyboard/button input, live HUD, pause and IndexedDB reload; no release or native device claim',
  backends: [],
};

async function selectedBuild() {
  const response = await fetch(new URL('/api/reload', base));
  const envelope = await response.json();
  assert(response.ok && envelope.ok, 'Build status unavailable');
  assert.equal(envelope.result.build_id, build, 'Selected publication changed');
  assert.equal(envelope.result.stale, false, 'Source changed during browser proof');
  return envelope.result;
}

async function ready(page) {
  await page.waitForFunction((expected) => {
    const progress = window.engineStudio?.progress();
    return (
      progress?.ready && progress.loaded_build_id === expected && progress.submitted_frames > 0
    );
  }, build);
}

async function state(page) {
  return page.evaluate(() => engineStudio.state());
}

async function pause(page) {
  await page.locator('#pause-button').click();
  await page.waitForFunction(() => !engineStudio.progress().running);
}

async function resume(page) {
  await page.locator('#pause-button').click();
  await page.waitForFunction(() => engineStudio.progress().running);
}

async function waitForFocus(page, field, value) {
  await page.waitForFunction(
    ({ resource, field, value }) => engineStudio.state().resources[resource][field] === value,
    { resource: STATE, field, value },
  );
}

async function checkHud(page, phase) {
  const current = (await state(page)).resources[STATE];
  assert(current.focus_status.includes(phase), `Expected ${phase} HUD state`);
  await page.waitForFunction(
    ({ id, expected }) =>
      document.querySelector(`#game-ui [data-entity-id="${id}"]`)?.innerText.trim() === expected,
    { id: HUD, expected: current.focus_status },
  );
  const text = await page.locator(`#game-ui [data-entity-id="${HUD}"]`).innerText();
  assert.equal(text.trim(), current.focus_status, 'DOM HUD differs from runtime binding');
  const layout = await page.evaluate(() => engineStudio.uiState());
  const check = checkLayout(layout, uiPolicy());
  assert(check.passed, JSON.stringify(check.failures));
  return { state: current, layout: check };
}

async function saveAcrossReload(page, slot) {
  const saved = await state(page);
  await page.locator('#save-game-button').click();
  await page.locator('#save-slot').fill(slot);
  await page.locator('#save-game-form button[type="submit"]').click();
  const savedRow = page.locator('#save-list .save-row').filter({ hasText: slot });
  await savedRow.waitFor();
  await page.reload({ waitUntil: 'domcontentloaded' });
  await ready(page);
  await page.locator('#play-button').click();
  await page.waitForFunction(() => engineStudio.progress().playing);
  await page.locator('#load-game-button').click();
  await page
    .locator('#save-list .save-row')
    .filter({ hasText: slot })
    .getByText('Load', { exact: true })
    .click();
  await page.waitForFunction(() => !engineStudio.progress().running);
  await page.locator('#save-game-dialog').waitFor({ state: 'hidden' });
  assert.deepEqual(await state(page), saved, 'Complete state changed across IndexedDB/page reload');
  return saved;
}

let browser;
try {
  const selection = await selectedBuild();
  report.simulation_identity = selection.identities.simulation;
  browser = await launchBrowser();
  report.browser = browser.version();
  for (const backend of ['webgl', 'webgpu']) {
    const row = { backend, passed: false, errors: [] };
    report.backends.push(row);
    const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
    const page = await context.newPage();
    page.setDefaultTimeout(30000);
    page.on('pageerror', (error) => row.errors.push(error.message));
    page.on('response', (response) => {
      if (response.status() >= 400 && !response.url().endsWith('/favicon.ico'))
        row.errors.push(`${response.status()} ${response.url()}`);
    });
    try {
      const url = new URL(base);
      url.searchParams.set('backend', backend);
      await page.goto(url.href, { waitUntil: 'domcontentloaded' });
      await ready(page);
      row.renderer = await page.evaluate(() => engineStudio.capabilities().renderer);
      assert.equal(row.renderer.backend, backend === 'webgl' ? 'Gl' : 'BrowserWebGpu');
      assert.equal(
        await page.evaluate(() => engineStudio.progress().application_identity),
        report.simulation_identity,
      );
      await page.locator('#play-button').click();
      await page.waitForFunction(() => engineStudio.progress().running);
      const initial = await state(page);
      await page.locator('#canvas').focus();
      await page.keyboard.down('KeyF');
      await waitForFocus(page, 'focus_activations', 1);
      await pause(page);
      await page.keyboard.up('KeyF');
      const active = await state(page);
      assert(active.resources[STATE].focus_active_ticks > 0, 'Focus expired before pause');
      assert(
        active.scene.entities[TARGET].components['engine.transform3d@1'].scale[0] >
          initial.scene.entities[TARGET].components['engine.transform3d@1'].scale[0],
      );
      row.active = await checkHud(page, 'ACTIVE');
      await page.waitForTimeout(500);
      assert.deepEqual(await state(page), active, 'Pause advanced state');
      await page.screenshot({ path: resolve(output, `${backend}-focus-active.png`) });
      const activeSave = await saveAcrossReload(page, 'focus-active');
      row.active_save_tick = activeSave.tick;
      await resume(page);
      await waitForFocus(page, 'focus_active_ticks', 0);
      await pause(page);
      row.cooldown = await checkHud(page, 'RECHARGING');
      assert(row.cooldown.state.focus_cooldown_ticks > 0);
      const cooldownSave = await saveAcrossReload(page, 'focus-cooldown');
      row.cooldown_save_tick = cooldownSave.tick;
      await page.screenshot({ path: resolve(output, `${backend}-focus-cooldown.png`) });
      await resume(page);
      await page.locator('#canvas').focus();
      await page.keyboard.down('KeyF');
      await waitForFocus(page, 'focus_held', true);
      await waitForFocus(page, 'focus_cooldown_ticks', 0);
      assert.equal((await state(page)).resources[STATE].focus_held, true, 'Held input was lost');
      await page.waitForFunction(
        (tick) => engineStudio.progress().tick > tick + 5,
        (await state(page)).tick,
      );
      await pause(page);
      await page.keyboard.up('KeyF');
      assert.equal(
        (await state(page)).resources[STATE].focus_activations,
        1,
        'Held/rejected press reactivated automatically',
      );
      row.ready = await checkHud(page, 'READY');
      await resume(page);
      // Let the release reach the shared input state before the next distinct press.
      await waitForFocus(page, 'focus_held', false);
      await page.locator(`#game-ui [data-entity-id="${BUTTON}"]`).click({ delay: 90 });
      await waitForFocus(page, 'focus_activations', 2);
      await pause(page);
      await checkHud(page, 'ACTIVE');
      await page.locator('#stop-button').click();
      await page.locator('#play-button').click();
      await page.waitForFunction(() => engineStudio.progress().running);
      await pause(page);
      const restarted = (await state(page)).resources[STATE];
      assert.equal(restarted.focus_activations, 0);
      assert.equal(restarted.focus_active_ticks, 0);
      assert.equal(restarted.focus_cooldown_ticks, 0);
      assert.equal(restarted.focus_timer, null);
      assert.deepEqual(row.errors, []);
      await writeFile(
        resolve(output, `${backend}-final-state.json`),
        JSON.stringify(await state(page)),
      );
      row.passed = true;
    } catch (error) {
      row.error = String(error.stack || error);
      await page
        .screenshot({ path: resolve(output, `${backend}-failure.png`), timeout: 5000 })
        .catch(() => {});
    } finally {
      await context.close();
    }
  }
  await selectedBuild();
  report.passed = report.backends.every((row) => row.passed);
} catch (error) {
  report.error = String(error.stack || error);
} finally {
  await browser?.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
