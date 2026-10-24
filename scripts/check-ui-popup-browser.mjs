// Real browser device input over the existing inventory scene and default factory.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const root = fileURLToPath(new URL('../', import.meta.url));
const args = argumentsMap();
assert.ok(
  args.has('proof') && args.has('output'),
  'Use --proof INVENTORY_CONFORMANCE --output NEW_DIRECTORY',
);
const proof = JSON.parse(await readFile(resolve(String(args.get('proof')), 'native.json'), 'utf8'));
assert.ok(
  proof.browser_popups?.scene && proof.browser_popups?.phases,
  'Inventory proof must contain default-factory browser phases',
);
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const id = (n) => `44000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const html = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css"><style>html,body{margin:0;width:100%;height:100%;overflow:hidden}</style><canvas id="canvas"></canvas><div id="game-ui"></div><script type="module">
import init,{initialize,WasmSimulation,ArenaRenderer} from '/pkg/engine_web.js';
import {GameHost} from '/game-host.js';
import {resizeRenderer,loadRenderAssets} from '/player-runtime.js';
window.errors=[];
window.ready=(async()=>{
  await init();initialize();
  const proof=await(await fetch('/proof.json')).json();
  const sim=new WasmSimulation(JSON.stringify(proof.browser_popups.scene),17);
  const canvas=document.getElementById('canvas');
  const renderer=await ArenaRenderer.create(canvas,new URL(location.href).searchParams.get('backend'));
  const host=new GameHost(canvas,document.getElementById('game-ui'),{onError:e=>window.errors.push(String(e))});
  host.audioEnabled=false;host.ui.unlock=()=>{};host.configure(proof.browser_popups.scene);
  await loadRenderAssets(renderer,sim);
  const draw=()=>{resizeRenderer(canvas,renderer,1);renderer.draw(sim);host.update(JSON.parse(sim.game_host_state_json()),{simulation:sim,running:true,playing:true,camera:JSON.parse(renderer.camera_json())});};
  let saved,detached;
  window.lab={
    stage:(name,reset=false)=>{const phase=proof.browser_popups.phases.find(p=>p.name===name);if(!phase)throw new Error('Missing phase '+name);sim.restore_checkpoint(JSON.stringify(phase.checkpoint));if(reset)host.configure(proof.browser_popups.scene);draw();},
    observation:()=>({ui:host.uiState(),checkpoint:JSON.parse(sim.checkpoint_json()),errors:window.errors}),
    save:()=>{saved=sim.save_game('Popup inventory');return JSON.parse(saved);},
    load:()=>{sim.load_game(saved);host.configure(proof.browser_popups.scene);draw();return JSON.parse(sim.checkpoint_json());},
    remember:()=>{detached=host.nodes.get('${id(101)}');},
    detached:()=>{detached.dispatchEvent(new PointerEvent('pointerenter',{pointerId:77,bubbles:false}));},
    blur:()=>{window.dispatchEvent(new Event('blur'));draw();},
  };
  const frame=()=>{draw();requestAnimationFrame(frame);};frame();return true;
})();window.ready.catch(()=>{});
</script>`;
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const report = {
  passed: false,
  wasm_sha256: hash(await readFile(resolve(root, 'web/pkg/engine_web_bg.wasm'))),
  proof_sha256: hash(JSON.stringify(proof)),
  scope:
    'Real mouse hover and keyboard focus popup delays, shared positioned DOM paint, viewport clamping, modal/lifetime/load interruption on WebGPU/WebGL. Reuses inventory geometry with the default SDK factory; no inventory rules or native window execution claim.',
  runs: [],
};
let server, browser;
try {
  server = await staticServer(resolve(root, 'web'), {
    compression: false,
    routes: new Map([
      ['/popup.html', { body: html, type: 'text/html' }],
      ['/proof.json', { body: JSON.stringify(proof), type: 'application/json' }],
    ]),
  });
  browser = await launchBrowser({});
  report.browser = browser.version();
  for (const backend of ['webgpu', 'webgl']) {
    const context = await browser.newContext({ viewport: { width: 800, height: 600 } });
    try {
      const page = await context.newPage();
      const errors = [];
      page.on('pageerror', (e) => errors.push(String(e)));
      await page.goto(`${server.url}/popup.html?backend=${backend}`);
      await page.evaluate(() => window.ready);
      const observation = () => page.evaluate(() => window.lab.observation());
      const visible = async () => (await observation()).ui.elements[id(120)]?.visible === true;
      const baseline = async () => {
        await page.mouse.move(790, 590);
        await page.evaluate(() => window.lab.stage('baseline', true));
        assert.equal(await visible(), false);
      };
      const waitVisible = (entity = id(120)) =>
        page.waitForFunction((entity) => {
          const node = document.querySelector(`[data-entity-id="${entity}"]`);
          return node && !node.hidden;
        }, entity);
      const hover = async () => {
        await page.mouse.move(90, 265);
      };
      await baseline();
      const surfaces = (await observation()).ui.popup_hover_surfaces;
      assert.ok(surfaces[id(122)], 'Decorative anchor child missing from shared hover surfaces');
      assert.equal(surfaces[id(123)], undefined, 'Unrelated decoration intercepted hover');
      for (const entity of [id(122), id(123)])
        assert.equal(
          await page
            .locator(`[data-entity-id="${entity}"]`)
            .evaluate((node) => getComputedStyle(node).pointerEvents),
          'none',
          'Decorative DOM surface intercepted game input',
        );
      const checkpoint = (await observation()).checkpoint;
      await hover();
      await page.waitForTimeout(180);
      assert.equal(await visible(), false, 'Hover ignored shared delay');
      await waitVisible();
      assert.deepEqual(
        (await observation()).checkpoint,
        checkpoint,
        'Tooltip observation changed saved state',
      );
      const paint = await page.locator(`[data-entity-id="${id(120)}"]`).evaluate((node) => {
        const r = node.getBoundingClientRect(),
          s = getComputedStyle(node);
        return {
          rect: [r.x, r.y, r.width, r.height],
          pointerEvents: s.pointerEvents,
          display: s.display,
        };
      });
      assert.deepEqual(
        paint.rect,
        (await observation()).ui.elements[id(120)].rect,
        'DOM placement differs from Rust',
      );
      assert.equal(paint.pointerEvents, 'none');
      assert.notEqual(paint.display, 'none');
      await page.screenshot({ path: resolve(output, `${backend}-hover.png`) });
      await page.locator(`[data-entity-id="${id(120)}"]`).evaluate((node) => {
        node.dispatchEvent(
          new PointerEvent('pointerdown', {
            pointerType: 'touch',
            pointerId: 99,
            bubbles: true,
          }),
        );
      });
      await page.waitForTimeout(40);
      assert.equal(await visible(), false, 'Touch start retained a previous mouse hover');
      await page.mouse.move(790, 590);
      await page.waitForTimeout(40);
      assert.equal(await visible(), false, 'Leaving anchor retained tooltip');
      await baseline();
      for (let n = 0; n < 10 && (await observation()).ui.focused !== id(101); n++)
        await page.keyboard.press('Tab');
      assert.equal(
        (await observation()).ui.focused,
        id(101),
        'Keyboard could not focus inventory source',
      );
      await page.waitForTimeout(180);
      assert.equal(await visible(), false, 'Focus ignored shared delay');
      await waitVisible();
      await page.keyboard.press('Tab');
      await page.waitForTimeout(40);
      assert.equal(await visible(), false, 'Focus departure retained tooltip');
      await baseline();
      await hover();
      await waitVisible();
      await page.evaluate(() => window.lab.stage('modal'));
      assert.equal(await visible(), false, 'Covered anchor retained tooltip');
      await baseline();
      await hover();
      await waitVisible();
      await page.evaluate(() => window.lab.remember());
      await page.evaluate(() => window.lab.stage('recreated'));
      assert.equal(await visible(), false, 'Recreated anchor inherited activation');
      await page.mouse.move(790, 590);
      await page.evaluate(() => window.lab.detached());
      await page.waitForTimeout(600);
      assert.equal(await visible(), false, 'Detached node activated replacement');
      await baseline();
      await hover();
      await waitVisible();
      await page.evaluate(() => window.lab.stage('anchor_destroyed'));
      assert.equal(await visible(), false, 'Destroyed anchor retained tooltip');
      await baseline();
      await hover();
      await waitVisible();
      const saved = await page.evaluate(() => window.lab.save());
      const loaded = await page.evaluate(() => window.lab.load());
      assert.deepEqual(loaded, saved.checkpoint, 'Load changed authoritative state');
      assert.equal(await visible(), false, 'Load restored tooltip activation');
      await page.mouse.move(790, 590);
      await hover();
      await waitVisible();
      await page.evaluate(() => window.lab.blur());
      assert.equal(await visible(), false, 'Focus loss retained tooltip activation');
      await baseline();
      await page.setViewportSize({ width: 320, height: 568 });
      await page.mouse.move(270, 265);
      await waitVisible(id(121));
      const clamped = (await observation()).ui.elements[id(121)];
      const wide = proof.browser_popups.phases.find((phase) => phase.name === 'baseline').layout
        .elements[id(121)];
      assert.ok(clamped.rect[0] < wide.rect[0], 'Narrow viewport did not reposition the popup');
      assert.ok(
        clamped.rect[0] >= 4 && clamped.rect[0] + clamped.rect[2] <= 316,
        'Popup escaped viewport horizontal margin',
      );
      assert.ok(
        clamped.rect[1] >= 4 && clamped.rect[1] + clamped.rect[3] <= 564,
        'Popup escaped viewport vertical margin',
      );
      await page.screenshot({ path: resolve(output, `${backend}-clamped.png`) });
      assert.deepEqual((await observation()).errors, []);
      assert.deepEqual(errors, []);
      report.runs.push({
        backend,
        passed: true,
        paint,
        clamped: clamped.rect,
        checks: [
          'hover/focus delay',
          'decorative child and unrelated overlay pass-through',
          'departure hides',
          'read-only checkpoint',
          'Rust/DOM placement',
          'passive tooltip',
          'touch start clears prior mouse hover (synthetic adapter event)',
          'modal interruption',
          'destroyed/recreated owner and detached node',
          'exact load transient reset',
          'focus loss',
          'narrow viewport clamp',
        ],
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
  await browser?.close();
  await server?.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify(report));
