// Bounded real-DOM controls; no game, engine build, participant or shared browser.
import assert from 'node:assert/strict';
import { mkdir, writeFile, readFile } from 'node:fs/promises';
import { resolve, join } from 'node:path';
import { createHash } from 'node:crypto';
import { parseArgs } from 'node:util';
import { launchBrowser } from '../browser/performance-browser.mjs';
import { measureButton, assertButtonGeometry } from './button-admission.mjs';
const { values: args } = parseArgs({ options: { output: { type: 'string' } } });
assert(args.output);
const output = resolve(args.output);
await mkdir(output);
const report = { format: 'agent-campaign-button-controls-v1', controls: [], passed: false };
const browser = await launchBrowser();
try {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  for (const control of [
    { name: 'usable', style: '', pass: true },
    { name: 'missing', missing: true, pass: false },
    { name: 'offscreen', style: 'left:2000px', pass: false },
    { name: 'outside_canvas', style: 'left:1000px', pass: false },
    { name: 'occluded', overlay: true, pass: false },
    { name: 'collapsed_two_pixels', style: 'width:2px', pass: false },
    { name: 'hidden', style: 'display:none', pass: false },
  ]) {
    await page.setContent(
      `<style>body{margin:0}#canvas{position:absolute;left:0;top:0;width:800px;height:600px}button{position:absolute;left:20px;top:20px;width:100px;height:40px;${control.style}}.cover{position:absolute;left:0;top:0;width:800px;height:600px;background:black;z-index:5}</style><canvas id="canvas"></canvas>${control.missing ? '' : '<button>Mission</button>'}${control.overlay ? '<div class="cover"></div>' : ''}`,
    );
    const button = page.locator('button');
    let admitted = false,
      geometry = null,
      error = null;
    try {
      const count = await button.count();
      const visible = count === 1 && (await button.isVisible());
      geometry = count === 1 ? await button.evaluate(measureButton) : null;
      assertButtonGeometry(count, visible, geometry);
      admitted = true;
    } catch (failure) {
      error = String(failure);
    }
    report.controls.push({
      name: control.name,
      expected_admitted: control.pass,
      admitted,
      geometry,
      error,
    });
    assert.equal(admitted, control.pass, control.name);
  }
  await context.close();
  report.passed = true;
} catch (error) {
  report.failure = String(error.stack ?? error);
} finally {
  await browser.close();
  report.harness_sha256 = createHash('sha256')
    .update(await readFile(new URL(import.meta.url)))
    .digest('hex');
  report.admission_sha256 = createHash('sha256')
    .update(await readFile(new URL('./button-admission.mjs', import.meta.url)))
    .digest('hex');
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n', {
    flag: 'wx',
  });
}
console.log(JSON.stringify({ passed: report.passed, output }));
process.exitCode = report.passed ? 0 : 1;
