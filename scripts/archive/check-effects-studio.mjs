// Exercise the shipped Studio panel against a real read-only Project service.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { argumentsMap, launchBrowser } from './performance-browser.mjs';
const options = argumentsMap();
assert(
  options.has('url') && options.has('output'),
  'Use --url OWNED_PROJECT_SERVICE --output NEW_DIRECTORY',
);
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const browser = await launchBrowser({ software: options.has('software') });
const reports = [];
try {
  for (const backend of ['webgpu', 'webgl']) {
    const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    const url = new URL(String(options.get('url')));
    url.searchParams.set(
      'scene',
      String(options.get('scene') || 'examples/particles3d.scene.json'),
    );
    url.searchParams.set('backend', backend);
    await page.goto(url.href);
    await page.waitForFunction(() => window.engineStudio?.progress().ready, null, {
      timeout: 120000,
    });
    const before = await page.evaluate(() => engineStudio.snapshot());
    await page.locator('[data-bottom="effects"]').click();
    await page.locator('[data-effect="refresh"]').click();
    await page.waitForFunction(() => !document.querySelector('[data-effect="preview"]').disabled);
    await page.locator('[data-effect="preview"]').click();
    await page.waitForFunction(() => engineStudio.effects().can_apply, null, { timeout: 120000 });
    const first = await page.evaluate(() => engineStudio.effects());
    assert(first.report.preview.instances.length > 0);
    assert.equal(first.report.preview.ticks, 12);
    assert.equal(first.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
    assert.deepEqual(
      await page.evaluate(() => engineStudio.snapshot()),
      before,
      'Isolated preview mutated editor',
    );
    await page.locator('[data-effect="step"]').click();
    await page.waitForFunction(() => engineStudio.effects().report?.preview.ticks === 13);
    const next = await page.evaluate(() => engineStudio.effects());
    assert.equal(next.report.preview.state.elapsed_ticks, 13);
    assert.equal(next.report.document_revision, first.report.document_revision);
    assert.equal(
      next.renderer.texture_resident_bytes,
      first.renderer.texture_resident_bytes,
      'Repeated preview leaked atlas memory',
    );
    await page.locator('[data-effect="candidate"]').fill(
      JSON.stringify({
        ...first.report.candidate_component['engine.particle_emitter@1'],
        capacity: 4,
      }),
    );
    assert.equal(await page.locator('[data-effect="apply"]').isDisabled(), true);
    await page.locator('[data-effect="preview"]').click();
    await page.waitForFunction(() => engineStudio.effects().report?.preview.instances.length === 4);
    const saturated = await page.evaluate(() => engineStudio.effects());
    assert(saturated.report.preview.state.dropped > 0);
    assert.deepEqual(
      await page.evaluate(() => engineStudio.snapshot()),
      before,
      'Candidate preview changed game or authored state',
    );
    await page.screenshot({ path: resolve(output, `${backend}.png`) });
    await page.locator('[data-effect="restart"]').click();
    await page.waitForFunction(() => engineStudio.effects().report?.preview.ticks === 0);
    assert.equal(
      (await page.evaluate(() => engineStudio.effects())).report.preview.instances.length,
      0,
    );
    assert.deepEqual(errors, []);
    reports.push({
      backend,
      passed: true,
      checks: [
        'shared Project preview',
        'detached renderer',
        'single-step',
        'seeded saturation',
        'candidate edit invalidates apply',
        'restart',
        'unchanged editor state',
      ],
      preview: saturated.report.preview.state,
      renderer: saturated.renderer,
    });
    await context.close();
  }
} finally {
  await browser.close();
}
const report = {
  passed: true,
  scope:
    'real Studio isolated particle panel; public mutation guards covered by Rust transport tests',
  runs: reports,
};
await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ passed: true, backends: reports.length, output }));
