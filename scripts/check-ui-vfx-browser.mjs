// Actual DOM input and WebGL/WebGPU drawing, with complete engine-only VFX replay.
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { argumentsMap, staticServer, launchBrowser } from './performance-browser.mjs';
const options = argumentsMap();
const budgets = Object.fromEntries(
  ['tick', 'draw', 'frame'].map((name) => {
    const key = name + '-p95-ms';
    const value = options.has(key) ? Number(options.get(key)) : null;
    if (value !== null && (!Number.isFinite(value) || value <= 0)) throw Error('Invalid ' + key);
    return [name, value];
  }),
);
const fixture = resolve(String(options.get('fixture')));
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const uiScene = await readFile(resolve(fixture, 'ui.scene.json'));
const fxScene = await readFile(resolve(fixture, 'effects/scene.json'));
const native = JSON.parse(await readFile(resolve(fixture, 'effects/native.json')));
const html = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css">
<style>html,body{margin:0;width:100%;height:100%;overflow:hidden}#canvas,#game-ui{position:absolute;inset:0;width:100%;height:100%}</style>
<canvas id="canvas"></canvas><div id="game-ui"></div><script type="module">
import init,{initialize,WasmSimulation,ArenaRenderer} from '/pkg/engine_web.js';
import {GameHost} from '/game-host.js';
import {loadRenderAssets,resizeRenderer} from '/player-runtime.js';
window.errors=[];
window.ready=(async()=>{
 await init();initialize();
 const source=await(await fetch('/__ui.json')).text();
 const sim=WasmSimulation.ui_preview(source,17);
 const canvas=document.querySelector('#canvas');
 const renderer=await ArenaRenderer.create(canvas,new URL(location.href).searchParams.get('backend'));
 const host=new GameHost(canvas,document.querySelector('#game-ui'),{onError:e=>errors.push(String(e))});
 host.audioEnabled=false;host.configure(JSON.parse(source));
 await loadRenderAssets(renderer,sim);
 const draw=()=>{resizeRenderer(canvas,renderer,1);renderer.draw(sim);host.update(JSON.parse(sim.game_host_state_json()),{simulation:sim,running:true,playing:true,camera:JSON.parse(renderer.camera_json())});};
 draw();let saved;
 window.lab={draw, tintPaint:(tint)=>{
   const id='d6000000-0000-4000-8000-000000000082';
   const node=host.nodes.get(id);const bitmap=node.querySelector('defs image');
   host.ui.writeImage(node,{...host.uiState().elements[id].image,tint},sim);
   return {retained:bitmap===node.querySelector('defs image'),filter:node.querySelector('g').getAttribute('filter')};
 },tick:()=>{sim.action_step(1,JSON.stringify(host.input(sim)));draw();},
   observation:()=>({layout:host.uiState(),state:JSON.parse(sim.state_json()),errors}),
   save:()=>{saved=sim.checkpoint_json();return saved;},
   restore:()=>{host.clearInput();sim.restore_checkpoint(saved);draw();return sim.checkpoint_json();},
   effects:async()=>{
    host.enabled=false;document.querySelector('#game-ui').hidden=true;
    const source=await(await fetch('/__fx.json')).text();
    const fx=WasmSimulation.effects_preview(source,0,17);
    await loadRenderAssets(renderer,fx);renderer.frame_scene(fx);await renderer.prepare_scene_render_pipeline(fx);
    const frames=[];
    for(const ticks of [0,9,21,15]){fx.action_step(ticks,'{"actions":{}}');const before=fx.checkpoint_json();renderer.draw(fx);if(before!==fx.checkpoint_json())throw Error('Draw mutated effect state');frames.push({ticks,checkpoint:JSON.parse(before),snapshot:JSON.parse(fx.state_json())});}
    const saved=fx.checkpoint_json();const restored=WasmSimulation.effects_preview(source,0,17);restored.restore_checkpoint(saved);
    for(let i=0;i<8;i++){fx.action_step(1,'{"actions":{}}');restored.action_step(1,'{"actions":{}}');if(fx.checkpoint_json()!==restored.checkpoint_json())throw Error('Combined effect restore differs');}
    const continued=JSON.parse(fx.checkpoint_json());restored.free();fx.free();
    const samples=[];
    for(const density of [128,512]){
      const candidate=JSON.parse(source);candidate.entities['d5000000-0000-4000-8000-000000000005'].components['engine.particle_emitter@1'].capacity=density;candidate.entities['d5000000-0000-4000-8000-000000000005'].components['engine.particle_emitter@1'].burst=density;
      const run=WasmSimulation.effects_preview(JSON.stringify(candidate),0,17);await loadRenderAssets(renderer,run);await renderer.prepare_scene_render_pipeline(run);
      const tick=[],draw=[],raf=[];let previous;
      for(let i=0;i<150;i++){
        const time=await new Promise(requestAnimationFrame);if(i>=30 && previous!==undefined)raf.push(time-previous);previous=time;
        let start=performance.now();run.action_step(1,'{"actions":{}}');const elapsed=performance.now()-start;
        start=performance.now();renderer.draw(run);const submitted=performance.now()-start;
        if(i>=30){tick.push(elapsed);draw.push(submitted);}
      }
      samples.push({density,tick_ms:tick,draw_submission_ms:draw,frame_interval_ms:raf,renderer:JSON.parse(renderer.capabilities_json())});run.free();
    }
    return {frames,continued,samples,errors};
   }
 };return true;
})();window.ready.catch(()=>{});
</script>`;
const server = await staticServer(resolve('web'), {
  assets: resolve(fixture, 'resources/player/assets'),
  verifyAssetHashes: true,
  routes: new Map([
    ['/__lab.html', { body: html, type: 'text/html' }],
    ['/__ui.json', { body: uiScene, type: 'application/json' }],
    ['/__fx.json', { body: fxScene, type: 'application/json' }],
  ]),
});
const report = {
  passed: false,
  budgets,
  backends: [],
  errors: [],
  wasm_sha256: createHash('sha256')
    .update(await readFile('web/pkg/engine_web_bg.wasm'))
    .digest('hex'),
  scope:
    'Real browser controls and bitmap/shaped text rendering; exact complete VFX native/Wasm replay; 120 measured frames after 30 warmup frames at two overlapping-particle densities. CPU submission and frame cadence, not GPU elapsed or fragment-count measurements.',
};
let browser;
const uid = (n) => `d6000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const selector = (n) => `[data-entity-id="${uid(n)}"]`;
try {
  browser = await launchBrowser();
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({ viewport: { width: 640, height: 520 } });
    page.on('pageerror', (e) => report.errors.push(String(e)));
    await page.goto(`${server.url}/__lab.html?backend=${backend}`);
    await page.evaluate(() => window.ready);
    const first = await page.evaluate(() => lab.observation());
    assert.equal(first.layout.elements[uid(80)].image.quads.length, 9);
    assert.ok((await page.locator(`${selector(80)} svg use`).count()) === 9);
    assert.ok((await page.locator(`${selector(81)} svg path`).count()) > 0);
    await page.mouse.move(100, 90);
    await page.evaluate(() => lab.draw());
    const button = '[data-entity-id="cb000000-0000-4000-8000-000000000003"]';
    const hover = await page.locator(button).evaluate((n) => getComputedStyle(n).backgroundColor);
    await page.mouse.down();
    await page.evaluate(() => lab.draw());
    const pressed = await page.locator(button).evaluate((n) => getComputedStyle(n).backgroundColor);
    assert.notEqual(pressed, hover);
    await page.mouse.up();
    await page.evaluate(() => lab.tick());
    await page.locator(selector(1)).fill('Pilot Café');
    await page.evaluate(() => lab.tick());
    await page.locator(selector(2)).check();
    await page.evaluate(() => lab.tick());
    await page.locator(selector(3)).focus();
    await page.keyboard.press('Home');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    await page.evaluate(() => lab.tick());
    await page.locator(selector(4)).focus();
    await page.locator(selector(4)).selectOption('b');
    await page.evaluate(() => lab.tick());
    await page.locator(selector(5)).focus();
    await page.keyboard.press('Home');
    await page.evaluate(() => lab.tick());
    const edited = await page.evaluate(() => lab.observation());
    const values = [1, 2, 3, 4, 5].map(
      (n) => edited.state.scene.entities[uid(n)].components['engine.ui_widget_state@1'].value,
    );
    assert.deepEqual(values, [
      { kind: 'text', value: 'Pilot Café' },
      { kind: 'toggle', value: true },
      { kind: 'number', value: 0.5 },
      { kind: 'selection', value: 'b' },
      { kind: 'selections', value: ['a'] },
    ]);
    const saved = await page.evaluate(() => lab.save());
    await page.locator(selector(1)).fill('Changed');
    await page.evaluate(() => lab.tick());
    assert.equal(await page.evaluate(() => lab.restore()), saved);
    const capture = await page.screenshot({ path: resolve(output, `${backend}-ui.png`) });
    const corner = await page.evaluate(async (png) => {
      const blob = await (await fetch('data:image/png;base64,' + png)).blob();
      const bitmap = await createImageBitmap(blob);
      const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
      const context = canvas.getContext('2d');
      context.drawImage(bitmap, 0, 0);
      const pixel = {
        corner: [...context.getImageData(216, 66, 1, 1).data],
        tinted: [...context.getImageData(31, 151, 1, 1).data],
      };
      bitmap.close();
      return pixel;
    }, capture.toString('base64'));
    assert.deepEqual(
      corner.corner,
      [240, 80, 60, 255],
      'Negative-layer nine-slice corner must paint above the game canvas',
    );
    assert.deepEqual(
      corner.tinted,
      [0, 20, 30, 255],
      'Tint multiplies encoded RGB and opacity over black',
    );
    const shaped = first.layout.elements[uid(81)].text;
    assert.ok(shaped.shaped.glyphs[0].position[1] > 10, 'Shaped text uses vertical alignment');
    assert.deepEqual(first.layout.elements[uid(82)].image.tint, [0, 0.5, 1, 0.5]);
    const whitePaint = await page.evaluate(() => lab.tintPaint([1, 1, 1, 1]));
    assert.deepEqual(whitePaint, { retained: true, filter: null });
    const fadedPaint = await page.evaluate(() => lab.tintPaint([0, 0.5, 1, 0.5]));
    assert.equal(fadedPaint.retained, true, 'Animated tint must retain bitmap/slice DOM');
    assert.ok(fadedPaint.filter?.includes('-tint'));
    assert.equal(
      await page.evaluate(() => lab.save()),
      saved,
      'Paint-only tint changes must not mutate the checkpoint',
    );
    const fx = await page.evaluate(() => lab.effects());
    assert.deepEqual(
      fx.frames,
      native.frames,
      'Complete combined VFX checkpoints/snapshots must equal native',
    );
    assert.deepEqual(fx.continued, native.continued, 'Save continuation must equal native');
    assert.deepEqual(fx.errors, []);
    for (const sample of fx.samples) {
      assert.equal(
        sample.renderer.particles.active_count,
        sample.density,
        'The stress scene must actually present its full particle density',
      );
      assert.ok(
        sample.renderer.trails.vertex_count > 0 && sample.renderer.trails.draw_count > 0,
        'The combined stress scene must draw its sequenced trail',
      );
      for (const key of ['tick_ms', 'draw_submission_ms', 'frame_interval_ms']) {
        assert.equal(sample[key].length, 120);
        assert.ok(sample[key].every((v) => Number.isFinite(v) && v >= 0));
        const sorted = [...sample[key]].sort((a, b) => a - b);
        sample[`${key}_summary`] = { median: sorted[60], p95: sorted[113], max: sorted[119] };
        const budget =
          budgets[{ tick_ms: 'tick', draw_submission_ms: 'draw', frame_interval_ms: 'frame' }[key]];
        if (budget !== null)
          assert.ok(
            sorted[113] <= budget,
            `${backend} density ${sample.density}: ${key} p95 ${sorted[113]} exceeds ${budget}`,
          );
      }
    }
    await page.screenshot({ path: resolve(output, `${backend}-effects.png`) });
    await writeFile(resolve(output, `${backend}.json`), JSON.stringify(fx, null, 2));
    report.backends.push({
      backend,
      passed: true,
      values,
      samples: fx.samples.map(
        ({ density, tick_ms_summary, draw_submission_ms_summary, frame_interval_ms_summary }) => ({
          density,
          tick_ms_summary,
          draw_submission_ms_summary,
          frame_interval_ms_summary,
        }),
      ),
    });
    await page.close();
  }
  assert.deepEqual(report.errors, []);
  assert.deepEqual(server.integrityErrors, []);
  report.passed = true;
} catch (error) {
  report.error = String(error);
  throw error;
} finally {
  await browser?.close();
  await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify(report, null, 2));
