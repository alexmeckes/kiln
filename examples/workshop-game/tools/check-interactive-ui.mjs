// Real devices and complete saves against a current Workshop development Studio.
// The fixed viewport is browser-only test chrome; all UI/game decisions stay in Rust.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser } from '../../../scripts/browser/performance-browser.mjs';
import { checkLayout, uiPolicy } from '../../../scripts/dev/ui-checks.mjs';

const STATE = 'workshop.state@1';
const PANEL_STATE = 'workshop.panel@1';
const id = (number) => `10000000-0000-4000-8000-${String(number).padStart(12, '0')}`;
const FOCUS = id(107),
  STATUS = id(108),
  PANEL = id(110),
  CLOSE = id(114),
  OPEN = id(115);
const LAUNCH = id(105);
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
    'Current development Studio and shared GameHost; real mouse/keyboard, portrait/landscape, WebGPU/WebGL2 and IndexedDB continuation. No native, physical touch, gamepad or packaged-player claim.',
  runs: [],
};
const selector = (entity) => `#game-ui [data-entity-id="${entity}"]`;
const state = (page) => page.evaluate(() => engineStudio.state());
const ui = (page) => page.evaluate(() => engineStudio.uiState());

async function selectedBuild() {
  const response = await fetch(new URL('/api/reload', base));
  const envelope = await response.json();
  assert(response.ok && envelope.ok, 'Build status unavailable');
  assert.equal(envelope.result.build_id, build, 'Selected publication changed');
  assert.equal(envelope.result.stale, false, 'Source changed during browser proof');
  return envelope.result;
}

async function ready(page, viewport) {
  await page.waitForFunction(
    ({ expected, viewport }) => {
      const progress = window.engineStudio?.progress();
      const observed = window.engineStudio?.uiState();
      const canvas = document.querySelector('#canvas')?.getBoundingClientRect();
      return (
        progress?.ready &&
        progress.loaded_build_id === expected &&
        progress.submitted_frames > 0 &&
        canvas?.width === viewport[0] &&
        canvas?.height === viewport[1] &&
        (!progress.playing || observed.viewport?.every((value, i) => value === viewport[i]))
      );
    },
    { expected: build, viewport },
  );
}

async function running(page, value) {
  if ((await page.evaluate(() => engineStudio.progress().running)) !== value)
    await page.locator('#pause-button').click();
  await page.waitForFunction((value) => engineStudio.progress().running === value, value);
}

async function waitField(page, resource, field, value) {
  await page.waitForFunction(
    ({ resource, field, value }) => engineStudio.state().resources[resource][field] === value,
    { resource, field, value },
  );
}

async function ticks(page, count) {
  const before = (await state(page)).tick;
  await page.waitForFunction((tick) => engineStudio.progress().tick >= tick, before + count);
}

async function armOpeningPause(page) {
  await page.evaluate((resource) => {
    window.workshopOpeningPause = { done: false, error: null };
    const deadline = performance.now() + 30000;
    const observe = () => {
      if (performance.now() > deadline) {
        window.workshopOpeningPause.error = 'Guide did not open before pause observer deadline';
        return;
      }
      if (engineStudio.state().resources[resource].open) {
        // Observe public state and use Studio chrome; never alter the runtime clock.
        document.querySelector('#pause-button').click();
        window.workshopOpeningPause.done = true;
      } else requestAnimationFrame(observe);
    };
    requestAnimationFrame(observe);
  }, PANEL_STATE);
}

async function paint(page, entity) {
  return page.locator(selector(entity)).evaluate((node) => {
    const rect = node.getBoundingClientRect(),
      canvas = document.querySelector('#canvas').getBoundingClientRect();
    const face = document.querySelector(`[data-entity-id="${node.dataset.entityId}-face"]`),
      painted = face && !face.hidden ? face : node,
      style = getComputedStyle(painted);
    return {
      text: painted.innerText.trim(),
      accessible_label: node.getAttribute('aria-label'),
      disabled: node.disabled,
      rect: [rect.x - canvas.x, rect.y - canvas.y, rect.width, rect.height],
      background: style.backgroundColor,
      color: style.color,
      display: style.display,
      visibility: style.visibility,
      top: document
        .elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2)
        ?.closest('[data-entity-id]')?.dataset.entityId,
    };
  });
}

async function checkUi(page) {
  const observed = await ui(page),
    check = checkLayout(observed, uiPolicy());
  assert(check.passed, JSON.stringify(check.failures));
  return observed;
}

async function checkFocus(page, expected, disabled) {
  const enabled = await page.evaluate(() => engineStudio.progress().running);
  await page.waitForFunction(
    ({ entity, expected, disabled }) => {
      const node = document.querySelector(`#game-ui [data-entity-id="${entity}"]`),
        face = document.querySelector(`#game-ui [data-entity-id="${entity}-face"]`);
      return (face || node)?.innerText.trim() === expected && node.disabled === disabled;
    },
    { entity: FOCUS, expected, disabled: disabled || !enabled },
  );
  const observed = await checkUi(page),
    current = await state(page);
  const style = current.scene.entities[FOCUS].components['engine.ui_style@1'];
  assert.equal(style.disabled ?? false, disabled);
  assert.equal(style.attention ?? false, !disabled);
  const painted = await paint(page, FOCUS);
  assert.equal(painted.text, expected);
  if (painted.accessible_label !== null) assert.equal(painted.accessible_label, expected);
  assert.equal(painted.disabled, disabled || !enabled);
  assert.equal(observed.elements[FOCUS].interactive, !disabled);
  assert.equal((await paint(page, STATUS)).text, current.resources[STATE].focus_status);
  if (!disabled && enabled)
    assert.equal(painted.top, FOCUS, 'Ready button has no physical hit target');
  return { tick: current.tick, state: current.resources[STATE], style, paint: painted };
}

async function physicalClick(page, entity, avoid = null) {
  const box = await page.locator(selector(entity)).boundingBox();
  assert(box && box.width > 0 && box.height > 0, `Missing target ${entity}`);
  const excluded = avoid ? await page.locator(selector(avoid)).boundingBox() : null;
  const points = [
    [0.5, 0.5],
    [0.02, 0.02],
    [0.98, 0.02],
    [0.02, 0.98],
    [0.98, 0.98],
  ].map(([x, y]) => [box.x + x * box.width, box.y + y * box.height]);
  const point = points.find(
    ([x, y]) =>
      !excluded ||
      x < excluded.x ||
      x > excluded.x + excluded.width ||
      y < excluded.y ||
      y > excluded.y + excluded.height,
  );
  assert(point, 'Covered target has no point outside the modal Close control');
  const hit = await page.evaluate(
    ([x, y]) =>
      document.elementFromPoint(x, y)?.closest('[data-entity-id]')?.dataset.entityId ?? null,
    point,
  );
  await page.mouse.click(...point);
  return { point, target_rect: box, excluded_rect: excluded, hit_entity: hit };
}

async function exactSave(page, viewport, slot, prefix) {
  const saved = await state(page),
    beforeUi = await checkUi(page);
  await writeFile(resolve(output, `${prefix}-saved.json`), JSON.stringify(saved));
  await page.locator('#save-game-button').click();
  await page.locator('#save-slot').fill(slot);
  await page.locator('#save-game-form button[type="submit"]').click();
  await page.locator('#save-list .save-row').filter({ hasText: slot }).waitFor();
  await page.reload({ waitUntil: 'domcontentloaded' });
  await ready(page, viewport);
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
  await ready(page, viewport);
  const restored = await state(page),
    afterUi = await checkUi(page);
  assert.deepEqual(restored, saved, 'Complete runtime state changed across IndexedDB/page reload');
  assert.deepEqual(afterUi.elements, beforeUi.elements, 'Restored UI layout/paint differs');
  assert.deepEqual(afterUi.routing, beforeUi.routing, 'Restored modal routing differs');
  assert.equal(afterUi.active_pointers, 0);
  assert.equal(afterUi.pending_controls, 0);
  await writeFile(resolve(output, `${prefix}-restored.json`), JSON.stringify(restored));
  return {
    tick: saved.tick,
    panel: saved.resources[PANEL_STATE],
    focus: saved.resources[STATE],
    focused: afterUi.focused,
  };
}

function gameCounters(snapshot) {
  const current = snapshot.resources[STATE];
  return {
    aim_x: current.aim_x,
    shots: current.shots,
    focus_activations: current.focus_activations,
  };
}

async function blockGameplay(page, count = 5) {
  const before = gameCounters(await state(page));
  // Space/Enter intentionally activate the focused modal close button. Exercise
  // aim/ability keys here and the covered launch button separately below.
  for (const code of ['KeyD', 'KeyF']) await page.keyboard.down(code);
  try {
    await ticks(page, count);
  } finally {
    for (const code of ['KeyD', 'KeyF']) await page.keyboard.up(code);
  }
  assert.deepEqual(gameCounters(await state(page)), before, 'Modal leaked physical gameplay input');
  assert.equal(await page.evaluate(() => engineStudio.progress().running), true);
  return before;
}

async function closePanel(page, restoreOpener) {
  const before = gameCounters(await state(page));
  await page.evaluate((resource) => {
    window.workshopClosingObservation = null;
    const observe = () => {
      const snapshot = engineStudio.state();
      if (snapshot.resources[resource].closing) {
        window.workshopClosingObservation = {
          tick: snapshot.tick,
          panel: snapshot.resources[resource],
          modal: engineStudio.uiState().routing.active_modal,
        };
      } else if (snapshot.resources[resource].open) requestAnimationFrame(observe);
    };
    requestAnimationFrame(observe);
  }, PANEL_STATE);
  // Establish these physical holds while the modal still owns input. Round trips
  // after Close cannot reliably fit inside an 18-tick animation on a busy host.
  for (const code of ['KeyD', 'KeyF']) await page.keyboard.down(code);
  // Space confirms the default modal button and must not also launch a marble.
  try {
    await page.keyboard.press('Space');
    await waitField(page, PANEL_STATE, 'open', false);
    await ticks(page, 3);
  } finally {
    for (const code of ['KeyD', 'KeyF']) await page.keyboard.up(code);
  }
  const closing = await page.evaluate(() => window.workshopClosingObservation);
  assert(closing, 'Exit animation was not observed');
  assert.equal(closing.modal, PANEL, 'Exit animation released modal early');
  assert.deepEqual(gameCounters(await state(page)), before, 'Exit/close leaked or retained input');
  assert.equal((await ui(page)).routing.active_modal, null);
  if (restoreOpener)
    assert.equal((await ui(page)).focused, OPEN, 'Close did not restore opener focus');
  return closing;
}

let browser;
try {
  const selection = await selectedBuild();
  report.simulation_identity = selection.identities.simulation;
  browser = await launchBrowser();
  report.browser = browser.version();
  for (const backend of ['webgl', 'webgpu'])
    for (const viewport of [
      [844, 390],
      [390, 844],
    ]) {
      const prefix = `${backend}-${viewport.join('x')}`,
        row = { backend, viewport, passed: false, errors: [] };
      report.runs.push(row);
      const context = await browser.newContext({
        viewport: { width: 1440, height: 1120 },
        deviceScaleFactor: 1,
      });
      const page = await context.newPage();
      page.setDefaultTimeout(30000);
      page.on('pageerror', (error) => row.errors.push(error.message));
      page.on('response', (response) => {
        if (response.status() >= 400 && !response.url().endsWith('/favicon.ico'))
          row.errors.push(`${response.status()} ${response.url()}`);
      });
      try {
        // Keep Studio's real save/play controls reachable while exercising exact game surface sizes.
        await page.addInitScript(
          ({ width, height }) =>
            document.addEventListener('DOMContentLoaded', () => {
              const style = document.createElement('style');
              style.textContent = `#viewport{position:fixed;left:20px;top:200px;width:${width}px;height:${height}px;min-height:0;flex:none;z-index:5}`;
              document.head.append(style);
            }),
          { width: viewport[0], height: viewport[1] },
        );
        const url = new URL(base);
        url.searchParams.set('backend', backend);
        await page.goto(url.href, { waitUntil: 'domcontentloaded' });
        await ready(page, viewport);
        row.renderer = await page.evaluate(() => engineStudio.capabilities().renderer);
        assert.equal(row.renderer.backend, backend === 'webgl' ? 'Gl' : 'BrowserWebGpu');
        assert.equal(
          await page.evaluate(() => engineStudio.progress().application_identity),
          report.simulation_identity,
        );
        await page.locator('#play-button').click();
        await page.waitForFunction(() => engineStudio.progress().running);
        row.ready = await checkFocus(page, 'FOCUS / F', false);
        await running(page, false);
        assert.deepEqual((await ui(page)).viewport, viewport);

        await running(page, true);
        await page.locator(selector(OPEN)).click();
        await waitField(page, PANEL_STATE, 'open', true);
        await waitField(page, PANEL_STATE, 'motion', null);
        assert.equal((await ui(page)).focused, CLOSE);
        await page.keyboard.press('Tab');
        assert.equal((await ui(page)).focused, CLOSE, 'Tab escaped modal');
        await page.keyboard.press('Shift+Tab');
        assert.equal((await ui(page)).focused, CLOSE, 'Reverse Tab escaped modal');
        await page.keyboard.press('Escape');
        assert.equal((await ui(page)).focused, CLOSE);
        assert.equal((await state(page)).resources[PANEL_STATE].open, true);
        await blockGameplay(page);
        const beforePointer = gameCounters(await state(page));
        row.covered_pointer = await physicalClick(page, LAUNCH, CLOSE);
        await ticks(page, 3);
        assert.deepEqual(
          gameCounters(await state(page)),
          beforePointer,
          'Covered launch button activated',
        );
        assert.equal((await ui(page)).elements[LAUNCH].interactive, false);
        await page.locator(selector(CLOSE)).click();
        await waitField(page, PANEL_STATE, 'open', false);
        assert.equal((await ui(page)).focused, OPEN, 'Pointer close did not restore opener');

        await armOpeningPause(page);
        await page.locator(selector(OPEN)).click();
        await page.waitForFunction(
          () => window.workshopOpeningPause.done || window.workshopOpeningPause.error,
        );
        assert.equal(await page.evaluate(() => window.workshopOpeningPause.error), null);
        await page.waitForFunction(() => !engineStudio.progress().running);
        const opening = await state(page),
          offset = opening.scene.entities[PANEL].components['engine.ui_motion@1'].offset;
        assert(offset[1] > -32 && offset[1] < 0, `Opening was not sampled mid-tween: ${offset}`);
        assert(opening.resources[PANEL_STATE].motion, 'Opening tween ticket missing');
        row.mid_opening = {
          tick: opening.tick,
          offset,
          paint: await paint(page, PANEL),
          pause_method:
            'Armed requestAnimationFrame observation of public Studio state clicks the existing Studio Pause button; real mouse opens the guide.',
        };
        await page
          .locator('#viewport')
          .screenshot({ path: resolve(output, `${prefix}-opening.png`) });
        row.opening_save = await exactSave(
          page,
          viewport,
          'interactive-opening',
          `${prefix}-opening`,
        );
        assert.equal(row.opening_save.focused, CLOSE, 'Load did not resolve modal default focus');
        assert.deepEqual(
          (await state(page)).scene.entities[PANEL].components['engine.ui_motion@1'].offset,
          offset,
        );
        await running(page, true);
        await waitField(page, PANEL_STATE, 'motion', null);
        await running(page, false);
        const openState = await state(page),
          openUi = await checkUi(page),
          openPaint = await paint(page, PANEL);
        assert.deepEqual(
          openState.scene.entities[PANEL].components['engine.ui_motion@1'].offset,
          [0, 0],
        );
        assert.deepEqual(
          openPaint.rect,
          openUi.elements[PANEL].rect,
          'DOM missed animated Rust geometry',
        );
        assert(
          openPaint.rect[1] > row.mid_opening.paint.rect[1],
          'Opening did not visibly move panel',
        );
        row.open = { tick: openState.tick, paint: openPaint, routing: openUi.routing };
        await page.locator('#viewport').screenshot({ path: resolve(output, `${prefix}-open.png`) });
        await running(page, true);
        row.closing = await closePanel(page, false);

        await page.locator('#canvas').focus();
        await page.keyboard.press('KeyF');
        await waitField(page, STATE, 'focus_activations', 1);
        await running(page, false);
        row.active = await checkFocus(page, 'FOCUS ACTIVE', true);
        assert.notEqual(
          row.active.paint.background,
          row.ready.paint.background,
          'Disabled style has no visible change',
        );
        await running(page, true);
        await waitField(page, STATE, 'focus_active_ticks', 0);
        await running(page, false);
        row.cooldown = await checkFocus(page, 'RECHARGING', true);
        assert(row.cooldown.state.focus_cooldown_ticks > 0);
        await running(page, true);
        await physicalClick(page, FOCUS);
        await ticks(page, 4);
        await running(page, false);
        assert.equal(
          (await state(page)).resources[STATE].focus_activations,
          1,
          'Disabled Focus activated',
        );
        row.cooldown_save = await exactSave(
          page,
          viewport,
          'interactive-cooldown',
          `${prefix}-cooldown`,
        );
        await checkFocus(page, 'RECHARGING', true);
        await page
          .locator('#viewport')
          .screenshot({ path: resolve(output, `${prefix}-cooldown.png`) });
        await running(page, true);
        await waitField(page, STATE, 'focus_cooldown_ticks', 0);
        row.rearmed = await checkFocus(page, 'FOCUS / F', false);
        await running(page, false);
        await running(page, true);
        await page.locator(selector(FOCUS)).click();
        await waitField(page, STATE, 'focus_activations', 2);
        await running(page, false);
        await checkFocus(page, 'FOCUS ACTIVE', true);
        assert.deepEqual(row.errors, []);
        row.passed = true;
      } catch (error) {
        row.error = String(error.stack || error);
        await Promise.all([state(page), ui(page)])
          .then(([state, ui]) =>
            writeFile(
              resolve(output, `${prefix}-failure-state.json`),
              JSON.stringify({ state, ui }, null, 2),
            ),
          )
          .catch(() => {});
        await page
          .screenshot({ path: resolve(output, `${prefix}-failure.png`), timeout: 5000 })
          .catch(() => {});
      } finally {
        await context.close();
        await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
      }
    }
  await selectedBuild();
  report.passed = report.runs.length === 4 && report.runs.every((row) => row.passed);
} catch (error) {
  report.error = String(error.stack || error);
} finally {
  await browser?.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
