// Execute an already-built fixture server on both real browser GPU backends.
import { launchBrowser } from './performance-browser.mjs';
import { mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';
import assert from 'node:assert/strict';
import { isDeepStrictEqual } from 'node:util';
const [url, output] = process.argv.slice(2);
if (!url || !output)
  throw new Error('Usage: node scripts/check-runtime-rendering.mjs URL FRESH_OUTPUT_DIR');
await mkdir(output); // Refuse to overwrite existing evidence.
const fixtureTimeout = Number(process.env.RUNTIME_RENDERING_TIMEOUT_MS) || 120000;
const root = fileURLToPath(new URL('../', import.meta.url));
const nativeCatalog = JSON.parse(
  execFileSync(resolve(root, 'target/debug/engine'), ['schema'], {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
  }),
).result.schema.components;
const browser = await launchBrowser();
try {
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({ viewport: { width: 640, height: 480 } });
    const errors = [];
    const consoleMessages = [];
    page.on('console', (message) =>
      consoleMessages.push({ type: message.type(), text: message.text() }),
    );
    page.on('pageerror', (error) => errors.push(String(error)));
    // Track in-flight requests so a stall names what it was waiting for (EI-419).
    const pending = new Set();
    page.on('request', (request) => pending.add(request.url()));
    page.on('requestfinished', (request) => pending.delete(request.url()));
    page.on('requestfailed', (request) => pending.delete(request.url()));
    const address = new URL(url);
    address.searchParams.set('backend', backend);
    await page.goto(address.toString());
    try {
      await page.waitForFunction(
        () => window.fixtureReport !== undefined,
        {},
        { timeout: fixtureTimeout },
      );
    } catch (error) {
      const state = await Promise.race([
        page.evaluate(() => ({
          case: window.fixtureCase ?? null,
          catalog: window.fixtureCatalog !== undefined,
          loaded: performance
            .getEntriesByType('resource')
            .map((entry) => new URL(entry.name).pathname),
        })),
        new Promise((done) => setTimeout(() => done('page unresponsive'), 5000)),
      ]).catch((evaluateError) => `page evaluate failed: ${evaluateError}`);
      throw new Error(
        `${backend}: fixtureReport not set within ${fixtureTimeout} ms. ` +
          `pending requests: ${JSON.stringify([...pending])}; page: ${JSON.stringify(state)}; ` +
          `page errors: ${JSON.stringify(errors)}; last console: ${JSON.stringify(consoleMessages.slice(-5))}`,
        { cause: error },
      );
    }
    const report = await page.evaluate(() => window.fixtureReport);
    try {
      if (report.passed) {
        // Legacy CLI runtime discovery is a union of optional plugins; compare
        // the complete authored component catalog to the browser's type-only preview.
        const catalog = await page.evaluate(() => window.fixtureCatalog.components);
        await writeFile(resolve(output, `${backend}-components.json`), JSON.stringify(catalog));
        assert.ok(
          isDeepStrictEqual(catalog, nativeCatalog),
          'Current native CLI and production Wasm component catalogs differ',
        );
        report.matching_native_wasm_component_catalog = true;
        assert.equal(await page.evaluate(() => window.surfaceLab.value()), false);
        // The rounded corner is clipped, while the center is a live shared widget.
        await page.mouse.click(181, 21);
        assert.equal(await page.evaluate(() => window.surfaceLab.commit()), false);
        await page.mouse.click(240, 70);
        assert.equal(await page.evaluate(() => window.surfaceLab.commit()), true);
        const saved = await page.evaluate(() => window.surfaceLab.save());
        await page.mouse.click(240, 70);
        assert.equal(await page.evaluate(() => window.surfaceLab.commit()), false);
        assert.deepEqual(await page.evaluate(() => window.surfaceLab.load()), saved);
        assert.equal(await page.evaluate(() => window.surfaceLab.value()), true);
        const pick = await page.evaluate(() => window.surfaceLab.pick(84, 84));
        assert.equal(pick.entity, 'e5100000-0000-4000-8000-000000000001');
        assert.equal(await page.evaluate(() => window.surfaceLab.pick(21, 21)), null);
        assert.equal(await page.evaluate(() => window.surfaceLab.pick(130, 84)), null);
        // Screenshot pixels include DOM masks; canvas readback alone cannot prove them.
        await page.evaluate(() => window.surfaceLab.draw());
        const png = await page.screenshot({ clip: { x: 0, y: 0, width: 320, height: 240 } });
        const pixels = await page.evaluate(async (base64) => {
          const image = new Image();
          image.src = 'data:image/png;base64,' + base64;
          await image.decode();
          const canvas = document.createElement('canvas');
          canvas.width = 320;
          canvas.height = 240;
          const ctx = canvas.getContext('2d');
          ctx.drawImage(image, 0, 0);
          return [
            [84, 84],
            [21, 21],
            [181, 21],
            [210, 45],
            [130, 84],
          ].map(([x, y]) => [...ctx.getImageData(x, y, 1, 1).data]);
        }, png.toString('base64'));
        assert.ok(pixels[0][0] > pixels[0][1] * 1.5, 'DOM panel hid the red GPU viewport');
        assert.ok(
          Math.abs(pixels[1][0] - pixels[1][1]) < 3,
          'Circular corner did not retain lower panel',
        );
        assert.ok(
          Math.abs(pixels[2][0] - pixels[2][1]) < 3,
          'Rounded widget corner painted outside mask',
        );
        // The shared toggle uses the platform checkbox face, not its entity's
        // authored background. Sample away from the checkmark itself.
        assert.ok(pixels[3][2] > pixels[2][2] + 100, 'Masked widget face did not paint');
        assert.deepEqual(pixels[4], pixels[1], 'Ancestor mask failed to clip the viewport');
        await page.evaluate(() => window.surfaceLab.resize());
        assert.deepEqual(await page.evaluate(() => window.surfaceLab.pick(84, 84)), pick);
        assert.equal(
          await page.evaluate(() => window.surfaceLab.replace()),
          true,
          'New runtime retained old UI view geometry',
        );
        report.ui_surfaces = {
          real_pointer: true,
          exact_save_restore: true,
          resize: true,
          candidate_owner_cleanup: true,
          pixels,
        };
      }
      await writeFile(
        resolve(output, `${backend}.json`),
        JSON.stringify({ ...report, page_errors: errors, console: consoleMessages }, null, 2),
      );
      await page.screenshot({ path: resolve(output, `${backend}.png`) });
      if (!report.passed || errors.length)
        throw new Error(
          `${backend}: ${JSON.stringify(report)}; ${errors}; console: ${JSON.stringify(consoleMessages)}`,
        );
      await page.close();
      console.log(
        `${backend}: ${report.cases.filter((item) => item.pixel_sha256).length} rendered, ${report.cases.filter((item) => item.unsupported_rejected).length} unsupported admissions rejected`,
      );
      await checkSharedSoftDepth(backend);
    } catch (error) {
      await writeFile(
        resolve(output, `${backend}-failure.json`),
        JSON.stringify(
          { error: String(error), report, page_errors: errors, console: consoleMessages },
          null,
          2,
        ),
      );
      await page.screenshot({ path: resolve(output, `${backend}-failure.png`) }).catch(() => {});
      throw error;
    }
  }
} finally {
  await browser.close();
}

// CPU billboard shaders share depth reconstruction with compute particles.
// Preserve a real WebGL/WebGPU regression instead of relying only on compilation.
async function checkSharedSoftDepth(backend) {
  const page = await browser.newPage({ viewport: { width: 900, height: 800 } });
  const errors = [];
  page.on('pageerror', (error) => errors.push(String(error)));
  const address = new URL('/effects-expansion.html', url);
  address.searchParams.set('backend', backend);
  try {
    await page.goto(address.toString());
    const results = [];
    const images = [];
    for (const name of ['Effects', 'Hard intersection']) {
      if (name !== 'Effects') await page.getByRole('button', { name, exact: true }).click();
      await page.waitForFunction(
        (name) => {
          try {
            const r = JSON.parse(document.querySelector('#result').textContent);
            return r.passed && r.name === name;
          } catch {
            return false;
          }
        },
        name,
        { timeout: 120000 },
      );
      results.push(JSON.parse(await page.locator('#result').textContent()));
      images.push(
        await page.locator('#canvas').screenshot({
          path: resolve(output, `${backend}-cpu-${name === 'Effects' ? 'soft' : 'hard'}.png`),
        }),
      );
    }
    assert.equal(
      images[0].equals(images[1]),
      false,
      'CPU soft/hard counterfactual rendered identical images',
    );
    assert.deepEqual(errors, []);
    await writeFile(
      resolve(output, `${backend}-cpu-soft-depth.json`),
      JSON.stringify({ passed: true, results }, null, 2),
    );
    console.log(`${backend}: shared CPU soft-depth counterfactual and saves passed`);
  } finally {
    await page.close();
  }
}
