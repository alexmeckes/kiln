// Physical input and read-only observations only. Storage uses the real toolbar.
import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';

const resource = 'interaction_proof.run@1';
const actor = 'b8200000-0000-4000-8000-000000000001';
const hud = 'b8200000-0000-4000-8000-000000000004';

export async function check({ page, backend, output }) {
  const checks = [];
  const observe = () => page.evaluate((key) => enginePlayer.snapshot().resources[key], resource);
  const waitProgress = (minimum) =>
    page.waitForFunction(
      ({ key, minimum }) => enginePlayer.snapshot().resources[key].hold.progress_ticks >= minimum,
      { key: resource, minimum },
    );
  const frames = async (count) => {
    const before = await page.evaluate(() => enginePlayer.progress().frames);
    await page.waitForFunction((end) => enginePlayer.progress().frames >= end, before + count);
  };
  const move = async (key, destination) => {
    await page.keyboard.down(key);
    try {
      await page.waitForFunction(
        ({ actor, destination }) =>
          enginePlayer.snapshot().scene.entities[actor].components['engine.transform3d@1']
            .translation[0] === destination,
        { actor, destination },
      );
    } finally {
      await page.keyboard.up(key);
    }
  };
  const save = async (name) => {
    await page.locator('#save-slot').fill(name);
    await page.locator('#save').click();
    await page.waitForFunction((name) => {
      const status = document.querySelector('#save-status');
      return status.dataset.error === 'false' && status.textContent.startsWith(`Saved “${name}”`);
    }, name);
  };
  const load = async (name) => {
    await page.locator('#save-slot').fill(name);
    await page.locator('#load').click();
    await page.waitForFunction((name) => {
      const status = document.querySelector('#save-status');
      return status.dataset.error === 'false' && status.textContent.startsWith(`Loaded “${name}”`);
    }, name);
    assert.equal(await page.locator('#pause').textContent(), 'Resume');
  };
  const screenshot = (name) =>
    page.screenshot({ path: resolve(output, `${backend}-interaction-${name}.png`) });
  try {
    await page.keyboard.down('e');
    await frames(20);
    await page.keyboard.up('e');
    assert.equal((await observe()).hold.progress_ticks, 0);
    checks.push('Out-of-range physical input cannot charge the switch');

    await move('ArrowRight', 2.5);
    await page.keyboard.down('e');
    await waitProgress(12);
    // Pause while E is still physically down. The host must clear that input.
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => document.querySelector('#pause').textContent === 'Resume');
    const partial = await observe();
    assert(partial.hold.progress_ticks > 0 && partial.hold.progress_ticks < 180);
    const pausedTick = await page.evaluate(() => enginePlayer.snapshot().tick);
    await frames(15);
    assert.deepEqual(await observe(), partial);
    assert.equal(await page.evaluate(() => enginePlayer.snapshot().tick), pausedTick);
    await screenshot('paused-partial');
    await save('interaction-partial');
    await page.locator('#pause').click();
    await frames(15);
    assert.deepEqual(await observe(), partial);
    await page.keyboard.up('e');
    checks.push(
      'Pause freezes state and resume clears held input without cancelling nearby progress',
    );

    await page.keyboard.down('e');
    await waitProgress(partial.hold.progress_ticks + 12);
    await page.keyboard.up('e');
    await page.reload({ waitUntil: 'domcontentloaded' });
    await page.waitForFunction(() => !!window.enginePlayer);
    await page.evaluate(() => enginePlayer.ready);
    assert.equal((await observe()).hold.progress_ticks, 0);
    await load('interaction-partial');
    assert.deepEqual(await observe(), partial);
    await frames(10);
    assert.deepEqual(await observe(), partial);
    await page.locator('#pause').click();
    await frames(10);
    assert.deepEqual(await observe(), partial);
    checks.push('IndexedDB save survives page reload and restores the exact partial interaction');

    await page.keyboard.down('e');
    await waitProgress(180);
    await frames(15);
    await page.keyboard.up('e');
    const completed = await observe();
    assert.equal(completed.activations, 1);
    assert.equal(completed.hud, 'Switch online');
    assert.equal(await page.locator(`[data-entity-id="${hud}"]`).textContent(), completed.hud);
    await screenshot('completed');
    await page.locator('#pause').click();
    await save('interaction-completed');
    await page.locator('#restart').click();
    await page.waitForFunction(
      (key) => enginePlayer.snapshot().resources[key].hold.progress_ticks === 0,
      resource,
    );
    await load('interaction-completed');
    assert.deepEqual(await observe(), completed);
    await page.locator('#pause').click();
    await page.keyboard.down('e');
    await frames(20);
    await page.keyboard.up('e');
    assert.deepEqual(await observe(), completed);
    checks.push(
      'Completion updates the rendered HUD once and a completed save never reissues its effect',
    );

    await page.keyboard.down('r');
    await page.waitForFunction(
      (key) => enginePlayer.snapshot().resources[key].hold.progress_ticks === 0,
      resource,
    );
    await page.keyboard.down('e');
    await waitProgress(12);
    await page.keyboard.up('e');
    await page.keyboard.up('r');
    assert.equal((await observe()).activations, 0);
    await move('ArrowLeft', 0);
    assert.equal((await observe()).hold.progress_ticks, 0);
    checks.push('Holding reset rearms once; leaving range cancels incomplete progress');
    const result = { passed: true, backend, checks, partial, completed, final: await observe() };
    await writeFile(
      resolve(output, `${backend}-interaction.json`),
      JSON.stringify(result, null, 2) + '\n',
    );
    return result;
  } finally {
    for (const key of ['e', 'r', 'ArrowLeft', 'ArrowRight']) await page.keyboard.up(key);
  }
}
