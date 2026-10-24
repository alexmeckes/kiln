import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';

const STATE = 'workshop.state@1';
const LAUNCH = '10000000-0000-4000-8000-000000000105';

async function state(page) {
  return page.evaluate((name) => enginePlayer.snapshot().resources[name], STATE);
}

async function aimAtGate(page) {
  const before = await state(page);
  const distance = before.target_x - before.aim_x;
  if (Math.abs(distance) < 0.12) return;
  const direction = Math.sign(distance);
  const key = direction > 0 ? 'KeyD' : 'KeyA';
  await page.locator('#canvas').focus();
  await page.keyboard.down(key);
  try {
    await page.waitForFunction(
      ({ name, target, direction }) => {
        const current = enginePlayer.snapshot().resources[name];
        return direction * (current.aim_x - target) >= -0.08;
      },
      { name: STATE, target: before.target_x, direction },
      { timeout: 10000, polling: 'raf' },
    );
  } finally {
    await page.keyboard.up(key);
  }
  const after = await state(page);
  assert(Math.abs(after.aim_x - after.target_x) < 0.4, 'Physical aim missed the lane');
}

async function deliver(page, score) {
  await aimAtGate(page);
  // Real pointer input exercises the authored UI action rather than injecting it.
  await page.locator(`[data-entity-id="${LAUNCH}"]`).click({ delay: 90 });
  await page.waitForFunction(
    ({ name, score }) => enginePlayer.snapshot().resources[name].score === score,
    { name: STATE, score },
    { timeout: 15000 },
  );
  assert.equal((await state(page)).shots, score, 'One press must fire exactly once');
}

export async function check({ page, backend, output }) {
  await page.locator('#restart').click();
  await page.waitForFunction(() => enginePlayer.progress().controls.running);
  assert.equal((await state(page)).score, 0);
  for (let score = 1; score <= 3; score++) await deliver(page, score);

  await page.locator('#pause').click();
  await page.waitForFunction(() => !enginePlayer.progress().controls.running);
  const saved = await page.evaluate(() => enginePlayer.snapshot());
  await page.locator('#save-slot').fill('shipping-trial');
  await page.locator('#save').click();
  await page.waitForFunction(() =>
    document.querySelector('#save-status').textContent.startsWith('Saved'),
  );
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForFunction(() => !!window.enginePlayer);
  await page.evaluate(() => enginePlayer.ready);
  await page.locator('#save-slot').fill('shipping-trial');
  await page.locator('#load').click();
  await page.waitForFunction(() =>
    document.querySelector('#save-status').textContent.startsWith('Loaded'),
  );
  assert.equal(await page.evaluate(() => enginePlayer.progress().controls.running), false);
  assert.deepEqual(
    await page.evaluate(() => enginePlayer.snapshot()),
    saved,
    'Reload must restore the complete saved state',
  );

  await page.evaluate(() => {
    enginePlayer.setProfiling(true);
    enginePlayer.resetProfile();
  });
  await page.locator('#pause').click();
  for (let score = 4; score <= 6; score++) await deliver(page, score);
  const complete = await state(page);
  assert.equal(complete.completed, true);
  assert.equal(complete.misses, 0);
  const profile = await page.evaluate(() => enginePlayer.profile());
  await writeFile(
    resolve(output, `${backend}-workshop-profile.json`),
    JSON.stringify(profile, null, 2),
  );
  await page.screenshot({ path: resolve(output, `${backend}-workshop-complete.png`) });

  await page.locator('#restart').click();
  await page.waitForFunction((name) => enginePlayer.snapshot().resources[name].shots === 0, STATE);
  assert.equal((await state(page)).score, 0);
  await deliver(page, 1);
  assert.equal((await state(page)).completed, false);
  return {
    passed: true,
    checks: [
      'physical aim and authored launch button',
      'six deliveries without misses',
      'complete paused save across page reload',
      'post-load continuation to victory',
      'restart and deliver again',
    ],
    completed: complete,
    performance: {
      scope:
        'Second half of this scripted game run; includes input/query automation overhead, not a sustained performance gate',
      report: `${backend}-workshop-profile.json`,
    },
  };
}
