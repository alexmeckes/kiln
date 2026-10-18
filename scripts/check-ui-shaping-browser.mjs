// Real shared Wasm layout + SVG adapter. Reuses a matched web/pkg; no game build.
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { staticServer, launchBrowser } from './performance-browser.mjs';
const proof = resolve(process.argv[2] || 'test-results/text-acceptance');
const output = resolve(process.argv[3] || 'test-results/text-browser');
await mkdir(output, { recursive: false });
const scene = await readFile(resolve(proof, 'scene.json'));
const expected = JSON.parse(await readFile(resolve(proof, 'native.json'), 'utf8'));
const html = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css"><style>body{margin:0;background:#111}#layer{position:absolute;inset:0}</style><div id="layer"></div><script type="module">
import init,{initialize,WasmSimulation} from '/pkg/engine_web.js';
import {GameHostUi,prepareMeasuredUiFonts} from '/game-host-ui.js';
window.errors=[];
window.ready=(async()=>{
 await init();initialize();
 const scene=await(await fetch('/__scene.json')).json();
 const sim=new WasmSimulation(JSON.stringify(scene),7);
 const before=sim.state_json();
 const host=new GameHostUi(document.querySelector('#layer'),{pulse(){},unlock(){},onError(e){errors.push(String(e));}});
 await prepareMeasuredUiFonts(sim);
 window.inspect=()=>{
  host.render(JSON.parse(sim.game_host_state_json()).scene,sim);
  const layout=JSON.parse(sim.ui_layout(JSON.stringify({viewport:[innerWidth,innerHeight],scroll:{}})));
  const paths=[...document.querySelectorAll('svg path')];
  return {layout,paths:paths.map(p=>({d:p.getAttribute('d'),transform:p.getAttribute('transform'),bounds:p.getBoundingClientRect().toJSON()})),fonts:[...document.fonts].length,unchanged:before===sim.state_json(),errors};
 };
 return true;
})();
</script>`;
const server = await staticServer(resolve('web'), {
  routes: new Map([
    ['/__shape.html', { body: html, type: 'text/html' }],
    ['/__scene.json', { body: scene, type: 'application/json' }],
  ]),
});
const report = {
  passed: false,
  cases: [],
  errors: [],
  wasm_sha256: createHash('sha256')
    .update(await readFile('web/pkg/engine_web_bg.wasm'))
    .digest('hex'),
};
let browser;
try {
  browser = await launchBrowser();
  const context = await browser.newContext();
  const page = await context.newPage();
  page.on('pageerror', (error) => report.errors.push(String(error)));
  for (let i = 0; i < expected.layouts.length; i++) {
    const native = expected.layouts[i];
    await page.setViewportSize({ width: native.viewport[0], height: native.viewport[1] });
    if (i === 0) {
      await page.goto(server.url + '/__shape.html');
      await page.evaluate(() => window.ready);
    }
    const actual = await page.evaluate(() => window.inspect());
    assert.deepEqual(actual.layout, native, 'Actual browser Wasm layout equals native');
    assert.equal(actual.fonts, 0, 'Outlined text must never load a browser/system font');
    assert.equal(actual.unchanged, true);
    assert.deepEqual(actual.errors, []);
    const shaped = Object.values(native.elements).flatMap((e) =>
      e.text?.shaped ? [e.text.shaped] : [],
    );
    assert.equal(
      actual.paths.length,
      shaped.reduce((n, s) => n + s.glyphs.length, 0),
    );
    assert(
      actual.paths.some((p) => p.bounds.width > 1 && p.bounds.height > 1),
      'SVG glyphs have nonempty painted bounds',
    );
    let index = 0;
    for (const s of shaped)
      for (const glyph of s.glyphs) {
        const path = actual.paths[index++];
        assert.equal(path.d, s.paths[glyph.glyph]);
        assert.equal(
          path.transform,
          `translate(${glyph.position[0]} ${glyph.position[1]}) scale(${glyph.scale} ${-glyph.scale})`,
        );
      }
    await page.screenshot({ path: resolve(output, `viewport-${i}.png`) });
    report.cases.push({ viewport: native.viewport, glyphs: actual.paths.length, unchanged: true });
  }
  assert.deepEqual(report.errors, []);
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  await browser?.close();
  await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify(report));
