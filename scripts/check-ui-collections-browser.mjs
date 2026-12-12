// Real browser wheel/key/pointer input using production GameHost and shared Rust policy.
import assert from 'node:assert/strict';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
import { collectionBrowserInputs } from './ui-collection-proof.mjs';

const args = argumentsMap();
assert.ok(
  args.has('proof') && args.has('output'),
  'Use --proof CONFORMANCE_DIRECTORY --output NEW_DIRECTORY',
);
const { digest, bytes, payload } = collectionBrowserInputs(String(args.get('proof')));
const hash = (data) => createHash('sha256').update(data).digest('hex');
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const id = (n) => `41000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const report = {
  passed: false,
  wasm_sha256: hash(await readFile('web/pkg/engine_web_bg.wasm')),
  proof_sha256: digest,
  proof_bytes: bytes,
  browser_input_bytes: Buffer.byteLength(payload),
  runs: [],
};
let browser, server;
try {
  server = await staticServer(resolve('web'), {
    compression: false,
    routes: new Map([
      [
        '/collection.html',
        { body: await readFile('scripts/fixtures/ui-collections-browser.html'), type: 'text/html' },
      ],
      [
        '/collection-fixture.mjs',
        {
          body: await readFile('scripts/fixtures/ui-collections-browser.mjs'),
          type: 'text/javascript',
        },
      ],
      ['/proof.json', { body: payload, type: 'application/json' }],
      [
        '/assets/9bf03372946a397bbabdc5fab90cc2fc38e9421342cab2b0cb11528d4b8da37f',
        { body: await readFile('scripts/fixtures/resource-green.png'), type: 'image/png' },
      ],
    ]),
  });
  browser = await launchBrowser({});
  for (const backend of ['webgpu', 'webgl']) {
    const context = await browser.newContext({
      viewport: { width: 800, height: 600 },
      hasTouch: true,
    });
    try {
      const page = await context.newPage();
      const errors = [];
      page.on('pageerror', (e) => errors.push(String(e)));
      await page.goto(`${server.url}/collection.html?backend=${backend}`);
      await page.evaluate(() => window.ready);
      const grid = page.locator(`[data-entity-id="${id(202)}"]`),
        list = page.locator(`[data-entity-id="${id(201)}"]`);
      const values = () => page.evaluate((id) => window.lab.value(id), id(202));
      const commit = () => page.evaluate(() => window.lab.commit());
      const cases = [];
      // Actual pointer movement paints shared feedback without a simulation tick.
      const feedback = () => page.evaluate(() => window.lab.feedback());
      await page.mouse.move(280, 95);
      await page.mouse.down();
      for (const [y, placement] of [
        [83, 'before'],
        [96, 'onto'],
        [109, 'after'],
      ]) {
        await page.mouse.move(100, y);
        await page.waitForFunction(
          (placement) => window.lab.feedback()?.target?.destination?.placement === placement,
          placement,
        );
        assert.equal((await feedback()).caption, 'item-0');
        const marker = page.locator('[data-drag-feedback="target"]');
        const bounds = await marker.boundingBox();
        assert.equal(bounds.height, placement === 'onto' ? 32 : 3);
        await commit();
      }
      await page.screenshot({ path: resolve(output, `${backend}-drag-feedback.png`) });
      await page.mouse.wheel(0, 64);
      await page.waitForFunction(
        () => window.lab.feedback()?.target?.destination?.item.id === 'item-2',
      );
      await commit();
      assert.equal((await feedback()).item.id, 'item-0');
      await page.mouse.move(100, 500);
      await page.waitForFunction(() => window.lab.feedback() && !window.lab.feedback().target);
      assert.equal(await page.locator('[data-drag-feedback="target"]').count(), 0);
      await page.mouse.up();
      assert.equal(await page.locator('[data-drag-feedback]').count(), 0);
      await commit();
      cases.push('feedback_placements_scroll_recycling_and_cancel');
      await page.evaluate(() => window.lab.stage('initial'));
      await page.evaluate(() => window.lab.save());
      await page.mouse.move(280, 95);
      await page.mouse.down();
      await page.mouse.move(100, 96);
      await page.waitForFunction(() => window.lab.feedback()?.target);
      await page.evaluate(() => window.lab.load());
      assert.equal(await feedback(), null);
      assert.equal(await page.locator('[data-drag-feedback]').count(), 0);
      await page.mouse.up();
      cases.push('load_removes_feedback_and_capture');
      assert.equal(await grid.locator('[role=option]').count(), 28);
      assert.equal(await list.locator('[role=option]').count(), 7);
      await grid.focus();
      await page.keyboard.press('End');
      await page.keyboard.press('Space');
      await commit();
      assert.deepEqual((await values()).value.value.selected, ['item-999']);
      assert.equal((await grid.getAttribute('aria-activedescendant')) !== null, true);
      cases.push('end_select_and_bounded_grid');
      await page.screenshot({ path: resolve(output, `${backend}-end.png`) });
      await page.evaluate(() => window.lab.save());
      const saved = (await values()).value.value;
      await page.mouse.move(400, 170);
      await page.mouse.wheel(0, -640);
      await page.waitForTimeout(60);
      await commit();
      assert.notEqual((await values()).value.value.anchor, saved.anchor);
      cases.push('real_wheel');
      await page.evaluate(() => window.lab.load());
      assert.deepEqual((await values()).value.value, saved);
      cases.push('save_restores_selection_focus_anchor');
      await page.keyboard.press('Tab');
      await grid.focus();
      await page.keyboard.press('Home');
      await commit();
      await grid.evaluate((node) => {
        window.retainedCollectionCell = node.querySelector('[role=option]');
      });
      await page.mouse.move(400, 170);
      for (const delta of [17, -17, 17, -17]) {
        await page.mouse.wheel(0, delta);
        await page.waitForTimeout(60);
        await commit();
        assert.equal(
          await grid.evaluate(
            (node) => window.retainedCollectionCell === node.querySelector('[role=option]'),
          ),
          true,
        );
        assert.equal(await grid.locator('[role=option]').count(), 32);
        assert.equal(
          await grid.locator('[role=option][data-item-id]').count(),
          delta > 0 ? 32 : 28,
        );
      }
      cases.push('partial_rows_reuse_cells_and_restore_item_bindings');
      const pooledNodes = await grid.locator('[role=option]').count();
      await page.mouse.move(280, 95);
      await page.mouse.down();
      await page.mouse.wheel(0, 320);
      await page.waitForTimeout(60);
      await page.mouse.up();
      await commit();
      assert.deepEqual((await values()).value.value.selected, ['item-999']);
      cases.push('recycled_cell_rejects_old_press');
      await page.mouse.click(280, 95);
      await commit();
      assert.ok((await values()).value.value.selected.includes('item-40'));
      cases.push('visible_stable_id_click');
      const dragEvents = () => page.evaluate(() => window.lab.events());
      await page.mouse.move(280, 95);
      await page.mouse.down();
      await page.mouse.move(300, 110);
      await commit();
      await page.mouse.wheel(0, 320);
      await page.waitForTimeout(60);
      await commit();
      await page.mouse.move(300, 370);
      await page.mouse.up();
      await commit();
      const drop = (await dragEvents()).at(-1);
      assert.equal(drop.kind, 'drop');
      assert.equal(drop.payload.value, 'item-40');
      assert.equal(drop.item.id, 'item-40');
      assert.equal(drop.target, id(203));
      assert.deepEqual((await values()).value.value.selected, ['item-999', 'item-40']);
      cases.push('item_drag_survives_scroll_and_cell_recycling');
      await page.evaluate(() => window.lab.stage('initial'));
      await page.mouse.move(280, 95);
      await page.mouse.down();
      await page.mouse.move(300, 370);
      await page.mouse.up();
      await page.evaluate(() => window.lab.stage('reordered', false));
      await commit();
      assert.deepEqual(await dragEvents(), []);
      cases.push('queued_item_drop_rejects_changed_source');
      await page.evaluate(() => window.lab.stage('initial'));
      await page.mouse.move(280, 95);
      await page.mouse.down();
      await page.mouse.move(300, 110);
      await commit();
      await page.evaluate(() => window.lab.stage('reordered', false));
      await page.mouse.move(300, 370);
      await page.mouse.up();
      await commit();
      assert.ok((await dragEvents()).every((e) => e.kind !== 'drop'));
      cases.push('source_change_cancels_active_item_capture');
      await page.evaluate(() => window.lab.stage('initial'));
      await page.evaluate(() => window.lab.save());
      await page.mouse.move(280, 95);
      await page.mouse.down();
      await page.mouse.move(300, 110);
      await page.evaluate(() => window.lab.load());
      await page.mouse.move(300, 370);
      await page.mouse.up();
      await commit();
      assert.deepEqual(await dragEvents(), []);
      assert.deepEqual((await values()).value.value.selected, []);
      cases.push('load_discards_item_gesture');
      for (const [target, item, points] of [
        [
          id(201),
          'item-0',
          [
            [100, 83],
            [100, 96],
            [100, 109],
          ],
        ],
        [
          id(202),
          'item-1',
          [
            [392, 96],
            [455, 96],
            [518, 96],
          ],
        ],
      ]) {
        for (const [index, point] of points.entries()) {
          await page.evaluate(() => window.lab.stage('initial'));
          await page.mouse.move(280, 95);
          await page.mouse.down();
          await page.mouse.move(...point);
          await page.mouse.up();
          await commit();
          const drop = (await dragEvents()).at(-1);
          assert.equal(drop.kind, 'drop');
          assert.equal(drop.target, target);
          assert.equal(drop.destination.item.id, item);
          assert.equal(drop.destination.placement, ['before', 'onto', 'after'][index]);
          assert.equal(drop.destination.axis, target === id(201) ? 'vertical' : 'horizontal');
          assert.deepEqual((await values()).value.value.selected, []);
        }
        cases.push(
          target === id(201)
            ? 'cross_collection_item_placements'
            : 'same_collection_item_placements',
        );
      }
      await page.evaluate(() => window.lab.stage('initial'));
      await page.mouse.move(280, 95);
      await page.mouse.down();
      await page.mouse.move(100, 96);
      await page.mouse.wheel(0, 64);
      await page.waitForTimeout(60);
      await commit();
      await page.mouse.up();
      // Commit another scroll before draining the queued drop: identity remains item-2.
      await page.evaluate((id) => window.lab.scrollTo(id, 'item-500'), id(201));
      const scrolledDrop = (await dragEvents()).at(-1);
      assert.equal(scrolledDrop.kind, 'drop');
      assert.equal(scrolledDrop.destination.item.id, 'item-2');
      cases.push('destination_scroll_preserves_sampled_item');
      await page.evaluate(() => window.lab.save());
      const savedDrop = await dragEvents();
      await commit();
      await page.evaluate(() => window.lab.load());
      assert.deepEqual(await dragEvents(), savedDrop);
      cases.push('save_restores_destination_observation');
      await page.evaluate(() => window.lab.stage('initial'));
      await page.mouse.move(280, 95);
      await page.mouse.down();
      await page.mouse.move(100, 128);
      await page.mouse.up();
      await page.evaluate(() => window.lab.stage('changed_destination', false));
      await commit();
      assert.ok((await dragEvents()).every((e) => e.kind !== 'drop'));
      cases.push('queued_drop_rejects_changed_destination');
      await page.evaluate(() => window.lab.stage('initial'));
      await page.mouse.move(280, 95);
      await page.mouse.down();
      await page.mouse.move(280, 180);
      await page.mouse.up();
      await commit();
      assert.equal((await dragEvents()).at(-1).kind, 'cancel');
      cases.push('disabled_destination_cancels');

      const nodes = await grid.locator('[role=option]').count();
      assert.ok(nodes <= 128);
      await page.evaluate(() => window.lab.stage('reordered'));
      assert.deepEqual((await values()).value.value.selected, ['item-999']);
      cases.push('reorder_restores_by_id');
      await page.evaluate((id) => window.lab.scrollTo(id, 'item-500'), id(202));
      assert.ok(await grid.locator('[data-item-id="item-500"]').count());
      cases.push('scroll_to_stable_id');
      await page.screenshot({ path: resolve(output, `${backend}-reordered.png`) });
      // Trusted browser touch input through Chromium's device input endpoint.
      const cdp = await context.newCDPSession(page);
      const touch = (type, points = []) =>
        cdp.send('Input.dispatchTouchEvent', {
          type,
          touchPoints: points.map(([x, y, id = 1]) => ({ x, y, id })),
        });
      const gesture = () => page.evaluate(() => window.lab.state().ui.collection_touch);
      const view = () =>
        page.evaluate((id) => window.lab.state().ui.elements[id].collection, id(202));
      await page.evaluate(() => window.lab.stage('initial'));
      await touch('touchStart', [[280, 95]]);
      await touch('touchEnd');
      await commit();
      assert.deepEqual((await values()).value.value.selected, ['item-0']);
      cases.push('real_touch_tap_selects_once');
      await page.evaluate(() => window.lab.stage('initial'));
      await touch('touchStart', [[280, 280]]);
      await touch('touchMove', [[280, 240]]);
      await touch('touchMove', [[280, 180]]);
      assert.equal((await gesture()).phase, 'scroll');
      assert.equal(await feedback(), null);
      await touch('touchEnd');
      assert.equal((await gesture()).phase, 'coast');
      await commit();
      const scrolled = (await view()).scroll;
      await page.waitForTimeout(120);
      await commit();
      assert.ok((await view()).scroll > scrolled, 'Inertia must advance the guarded scroll draft');
      assert.deepEqual((await values()).value.value.selected, []);
      assert.deepEqual(await page.evaluate(() => window.lab.events()), []);
      await page.evaluate(() => window.lab.save());
      const savedValue = await values();
      await page.evaluate(() => window.lab.load());
      await page.waitForTimeout(100);
      await commit();
      assert.deepEqual((await values()).value, savedValue.value);
      assert.ok(!(await gesture()).entity);
      cases.push('real_touch_swipe_inertia_save_load_reset');
      await page.evaluate(() => window.lab.stage('initial'));
      await touch('touchStart', [[280, 95]]);
      await page.waitForFunction(() => window.lab.state().ui.collection_touch.phase === 'drag');
      assert.equal((await feedback()).caption, 'item-0');
      await commit();
      await touch('touchMove', [[300, 370]]);
      await touch('touchEnd');
      await commit();
      assert.equal((await page.evaluate(() => window.lab.events())).at(-1).target, id(203));
      assert.deepEqual((await values()).value.value.selected, []);
      cases.push('real_touch_hold_drag_drop');
      await page.evaluate(() => window.lab.stage('initial'));
      await touch('touchStart', [[280, 95]]);
      await page.waitForFunction(() => window.lab.state().ui.collection_touch.phase === 'drag');
      await touch('touchCancel');
      await commit();
      assert.equal((await page.evaluate(() => window.lab.events())).at(-1).kind, 'cancel');
      assert.equal(await feedback(), null);
      cases.push('real_touch_cancel_clears_drag');
      await page.evaluate(() => window.lab.stage('initial'));
      await touch('touchStart', [[280, 95]]);
      await page.evaluate(() => window.lab.stage('reordered', false));
      await touch('touchEnd');
      await commit();
      assert.deepEqual((await values()).value.value.selected, ['item-999']);
      assert.ok(!(await gesture()).entity);
      cases.push('real_touch_source_replacement_cancels_pending_tap');
      await cdp.detach();
      await page.evaluate(() => window.lab.stage('presented'));
      const cells = grid.locator('[data-collection-pool] > [role="option"]');
      const first = cells.first();
      assert.equal(await first.getAttribute('data-item-id'), 'item-0');
      assert.equal(await first.locator('[data-collection-text]').count(), 3);
      assert.equal(await first.locator('svg[aria-hidden="true"]').count(), 1);
      assert.match(await first.innerText(), /Rare/);
      assert.match(await first.innerText(), /×1/);
      assert.equal(await cells.nth(1).locator('svg[aria-hidden="true"]').count(), 0);
      await first.click();
      await commit();
      assert.equal(await first.getAttribute('aria-selected'), 'true');
      assert.equal(await cells.nth(12).getAttribute('aria-disabled'), 'true');
      assert.equal(await cells.nth(12).evaluate((node) => getComputedStyle(node).opacity), '0.45');
      await page.screenshot({ path: resolve(output, `${backend}-rich-cells.png`) });
      await page.evaluate(() => window.lab.save());
      await page.evaluate((id) => window.lab.scrollTo(id, 'item-40'), id(202));
      assert.notEqual(await first.getAttribute('data-item-id'), 'item-0');
      assert.equal(await first.locator('svg[aria-hidden="true"]').count(), 0);
      assert.equal(await first.locator('[data-collection-text]:visible').count(), 1);
      assert.ok((await cells.count()) <= 128);
      await page.evaluate(() => window.lab.load());
      assert.equal(await cells.first().getAttribute('data-item-id'), 'item-0');
      assert.match(await cells.first().innerText(), /×1/);
      cases.push('rich_cell_images_measured_text_recycling_and_save');

      // Button identity comes from shared Rust reports, never a recycled slot.
      await page.evaluate(() => window.lab.buttons());
      const iconAdmission = await page.evaluate(() =>
        window.lab.buttonImageAdmission(
          '9bf03372946a397bbabdc5fab90cc2fc38e9421342cab2b0cb11528d4b8da37f',
        ),
      );
      assert.equal(iconAdmission.declared, true);
      assert.ok(iconAdmission.url);
      assert.ok(!iconAdmission.visibleItems.includes('item-19'));
      cases.push('offscreen_button_icon_admitted_before_scrolling');
      const buttonView = await page.evaluate(() => window.lab.buttonView());
      assert.ok(buttonView, 'Button proof must expose visible collection buttons');
      const buttonOwner = buttonView.owner;
      const buttonCell = buttonView.collection.cells.find(
        (cell) => !cell.disabled && cell.buttons?.some((button) => !button.disabled),
      );
      const templateButton = buttonCell.buttons.find((button) => !button.disabled);
      const buttonNode = page.locator(
        `[data-entity-id="${buttonOwner}"] [data-item-id="${buttonCell.id}"] [data-collection-button="${templateButton.id}"]`,
      );
      const activationEvents = () => page.evaluate(() => window.lab.activations());
      const buttonPoint = async () => {
        const bounds = await buttonNode.boundingBox();
        assert.ok(bounds);
        return [bounds.x + bounds.width / 2, bounds.y + bounds.height / 2];
      };
      await page.mouse.move(...(await buttonPoint()));
      await page.mouse.down();
      await page.evaluate(() => window.lab.stage('button_price_changed', false));
      await page.mouse.up();
      await commit();
      assert.equal((await activationEvents()).length, 1);
      assert.equal((await activationEvents())[0].item, buttonCell.id);
      assert.equal((await activationEvents())[0].button, templateButton.id);
      assert.deepEqual(
        (await page.evaluate((owner) => window.lab.value(owner), buttonOwner)).value.value.selected,
        [],
      );
      cases.push('button_price_update_during_mouse_capture_activates_once_without_selection');
      for (const checkpoint of ['button_structure_changed', 'button_disabled_changed']) {
        await page.evaluate(() => window.lab.buttons());
        await page.mouse.move(...(await buttonPoint()));
        await page.mouse.down();
        await page.evaluate((name) => window.lab.stage(name, false), checkpoint);
        await page.mouse.up();
        await commit();
        assert.deepEqual(await activationEvents(), []);
      }
      cases.push('button_structure_and_disabled_updates_reject_capture');
      await page.evaluate(() => window.lab.buttons());
      await page.locator(`[data-entity-id="${buttonOwner}"]`).focus();
      await page.keyboard.press('Home');
      await page.keyboard.press('ArrowRight');
      await page.keyboard.press('Enter');
      await commit();
      assert.equal((await activationEvents()).length, 1);
      cases.push('button_keyboard_focus_and_activation');
      await page.evaluate(() => window.lab.buttons());
      const buttonCdp = await context.newCDPSession(page);
      const dispatchButtonTouch = (type, points = []) =>
        buttonCdp.send('Input.dispatchTouchEvent', {
          type,
          touchPoints: points.map(([x, y]) => ({ x, y, id: 1 })),
        });
      const [buttonX, buttonY] = await buttonPoint();
      await dispatchButtonTouch('touchStart', [[buttonX, buttonY]]);
      await dispatchButtonTouch('touchMove', [[buttonX, buttonY + 20]]);
      await dispatchButtonTouch('touchEnd');
      await commit();
      assert.deepEqual(await activationEvents(), []);
      assert.deepEqual(await dragEvents(), []);
      cases.push('button_touch_scroll_cancels_activation_and_never_starts_drag');
      await buttonCdp.detach();
      await page.screenshot({ path: resolve(output, `${backend}-collection-buttons.png`) });

      assert.deepEqual(errors, []);
      assert.deepEqual((await page.evaluate(() => window.lab.state())).errors, []);
      const resourceReads = await page.evaluate(() => window.lab.resourceReads);
      if (resourceReads.direct) {
        assert.equal(resourceReads.snapshots, 2);
        assert.equal(resourceReads.checked.length, 2);
      }
      report.runs.push({
        backend,
        cases,
        max_observed_grid_nodes: Math.max(pooledNodes, nodes),
        resource_reads: resourceReads,
      });
    } finally {
      await context.close();
    }
  }
  report.passed = true;
} catch (error) {
  report.failure = String(error.stack || error);
  process.exitCode = 1;
} finally {
  if (browser) await browser.close();
  if (server) await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify(report));
