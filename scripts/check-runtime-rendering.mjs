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
    const address = new URL(url);
    address.searchParams.set('backend', backend);
    await page.goto(address.toString());
    await page.waitForFunction(() => window.fixtureReport !== undefined, {}, { timeout: 120000 });
    const report = await page.evaluate(() => window.fixtureReport);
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
  }
} finally {
  await browser.close();
}
