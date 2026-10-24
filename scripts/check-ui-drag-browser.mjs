// Actual browser pointer capture + shared Rust policy; no game or build cache.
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
  'Use --proof CONFORMANCE_DIRECTORY --output NEW_DIRECTORY',
);
const proof = JSON.parse(await readFile(resolve(String(args.get('proof')), 'native.json'), 'utf8'));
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
  let sim=new WasmSimulation(JSON.stringify(proof.scene),17);
  const canvas=document.getElementById('canvas');
  const renderer=await ArenaRenderer.create(canvas,new URL(location.href).searchParams.get('backend'));
  const host=new GameHost(canvas,document.getElementById('game-ui'),{onError:e=>window.errors.push(String(e))});
  host.audioEnabled=false;host.ui.unlock=()=>{};host.configure(proof.scene);
  await loadRenderAssets(renderer,sim);
  const draw=()=>{
    resizeRenderer(canvas,renderer,1);renderer.draw(sim);
    host.update(JSON.parse(sim.game_host_state_json()),{simulation:sim,running:true,playing:true,camera:JSON.parse(renderer.camera_json())});
  };
  draw();let saved,stale;
  window.lab={
    stage:(name,reset=false)=>{
      const phase=proof.phases.find(p=>p.name===name);
      if(!phase)throw new Error('Missing fixture phase '+name);
      sim.restore_checkpoint(JSON.stringify(phase.checkpoint));
      if(reset)host.configure(proof.scene);
      draw();
    },
    observation:()=>({ui:host.uiState(),state:JSON.parse(sim.state_json()),errors:window.errors}),
    commit:()=>{const input=host.input(sim);sim.action_step(1,JSON.stringify(input));draw();return input;},
    save:()=>{saved=sim.save_game('Drag fixture');return JSON.parse(saved);},
    load:()=>{sim.load_game(saved);host.configure(proof.scene);draw();return JSON.parse(sim.checkpoint_json());},
    remember:()=>{stale=host.nodes.get('${id(1)}');},
    detached:()=>{stale.dispatchEvent(new PointerEvent('pointerdown',{pointerId:77,button:0,clientX:70,clientY:70,bubbles:true}));},
    blur:()=>window.dispatchEvent(new Event('blur')),
    overlap:()=>{
      const scene=structuredClone(proof.scene);
      scene.entities['${id(4)}']=structuredClone(scene.entities['${id(1)}']);
      scene.entities['${id(4)}'].label='Top same-z source';
      const previous=sim;
      sim=new WasmSimulation(JSON.stringify(scene),17);
      host.configure(scene);previous.free();draw();
      host.nodes.get('${id(1)}').remove();
      host.nodes.delete('${id(1)}');
      draw();
      return document.elementFromPoint(70,70)?.closest('[data-entity-id]')?.dataset.entityId;
    },
  };
  return true;
})();window.ready.catch(()=>{});
</script>`;
let server, browser;
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const report = {
  passed: false,
  wasm_sha256: hash(await readFile(resolve(root, 'web/pkg/engine_web_bg.wasm'))),
  proof_sha256: hash(JSON.stringify(proof)),
  runs: [],
  scope:
    'Real browser mouse pointer capture/threshold/drop on WebGPU/WebGL. Native checkpoints drive modal/lifetime changes; synthetic window blur checks host cancellation. No game rules, physical mobile or accessibility claim.',
};
try {
  server = await staticServer(resolve(root, 'web'), {
    compression: false,
    routes: new Map([
      ['/drag.html', { body: html, type: 'text/html' }],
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
      page.on('pageerror', (error) => errors.push(String(error)));
      await page.goto(`${server.url}/drag.html?backend=${backend}`);
      await page.evaluate(() => window.ready);
      const observation = () => page.evaluate(() => window.lab.observation());
      const commit = () => page.evaluate(() => window.lab.commit());
      const baseline = () => page.evaluate(() => window.lab.stage('baseline', true));
      const kinds = (input) =>
        (input.messages || [])
          .filter((m) => m.channel === 'engine.ui.drag@1')
          .map((m) => m.payload.kind);
      const delivered = async () =>
        (await observation()).state.resources['engine.ui_drag_events@1'].events;
      const start = async () => {
        await page.mouse.move(70, 70);
        await page.mouse.down();
        await page.mouse.move(300, 80, { steps: 4 });
        assert.deepEqual(kinds(await commit()), ['start', 'move']);
        assert.equal((await observation()).ui.drag.dragging, true);
      };
      await baseline();
      await page.keyboard.press('Tab');
      assert.equal((await observation()).ui.focused, id(1), 'Drag source missing from Tab order');
      await page.keyboard.press('Enter');
      await page.keyboard.press('Space');
      const focusInput = await commit();
      assert.deepEqual(kinds(focusInput), [], 'Keyboard focus synthesized a drag');
      assert.ok(
        Object.values(focusInput.actions || {}).every((value) => value === 0),
        'Keyboard focus synthesized a game action',
      );
      await baseline();
      await page.mouse.move(70, 70);
      await page.mouse.down();
      assert.equal((await observation()).ui.focused, id(1), 'Pointer capture did not focus source');
      await page.mouse.move(73, 72);
      assert.deepEqual(kinds(await commit()), [], 'Below-threshold pointer became semantic drag');
      assert.equal((await observation()).ui.drag.dragging, false);
      await page.mouse.up();
      assert.deepEqual(kinds(await commit()), []);
      await start();
      await page.mouse.up();
      assert.deepEqual(kinds(await commit()), ['drop']);
      assert.equal((await delivered())[0].target, id(2));
      assert.equal((await observation()).ui.active_pointers, 0);
      // Let the canvas submission and the DOM overlay reach the same compositor
      // frame before retaining visual evidence, especially with WebGL.
      await page.evaluate(
        () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
      );
      const paint = await page.evaluate(
        (ids) =>
          ids.map((entity) => {
            const node = document.querySelector(`[data-entity-id="${entity}"]`);
            const style = getComputedStyle(node);
            const rect = node.getBoundingClientRect();
            return {
              entity,
              rect: [rect.x, rect.y, rect.width, rect.height],
              display: style.display,
              visibility: style.visibility,
              opacity: style.opacity,
              background: style.backgroundColor,
              top: document
                .elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2)
                ?.closest('[data-entity-id]')?.dataset.entityId,
            };
          }),
        [id(1), id(2), id(3)],
      );
      for (const [index, entry] of paint.entries()) {
        assert.deepEqual(
          entry.rect,
          [
            [40, 40, 100, 80],
            [260, 40, 120, 100],
            [440, 40, 120, 100],
          ][index],
        );
        assert.notEqual(entry.display, 'none');
        assert.equal(entry.visibility, 'visible');
        assert.equal(entry.opacity, '1');
        assert.equal(entry.top, entry.entity);
      }
      await page.screenshot({ path: resolve(output, `${backend}-drop.png`) });
      await page.mouse.move(70, 70);
      await page.mouse.down();
      await page.mouse.move(480, 80, { steps: 4 });
      await page.mouse.up();
      assert.deepEqual(
        kinds(await commit()),
        ['start', 'move', 'cancel'],
        'Incompatible target accepted a drop',
      );
      assert.ok((await delivered()).every((event) => event.kind !== 'drop'));
      await baseline();
      await start();
      await page.evaluate(() => window.lab.stage('modal'));
      assert.equal((await observation()).ui.active_pointers, 0, 'Modal retained physical capture');
      await page.mouse.up();
      const modalInput = await commit();
      assert.ok(
        kinds(modalInput).every((kind) => kind !== 'drop'),
        'Modal interruption delivered drop',
      );
      await baseline();
      await start();
      await page.mouse.up();
      await page.evaluate(() => window.lab.stage('modal'));
      assert.deepEqual(kinds(await commit()), ['drop']);
      assert.deepEqual(await delivered(), [], 'Queued covered drop committed');
      assert.ok(
        (await observation()).state.events.some((event) => event.kind === 'ui.drag_rejected'),
      );
      await page.evaluate(() => window.lab.stage('baseline'));
      await start();
      await page.mouse.up();
      await commit();
      assert.equal((await delivered())[0].target, id(2), 'Rejected queue poisoned the next drag');
      await baseline();
      await start();
      await page.evaluate(() => window.lab.remember());
      await page.evaluate(() => window.lab.stage('recreated'));
      assert.equal(
        (await observation()).ui.active_pointers,
        0,
        'Recreated source retained capture',
      );
      await page.evaluate(() => window.lab.detached());
      assert.equal(
        (await observation()).ui.active_pointers,
        0,
        'Detached node acquired replacement',
      );
      await page.mouse.up();
      await commit();
      await baseline();
      await start();
      await page.evaluate(() => window.lab.blur());
      assert.equal((await observation()).ui.active_pointers, 0, 'Focus loss retained capture');
      await page.mouse.up();
      assert.deepEqual(kinds(await commit()), ['cancel']);
      await baseline();
      await start();
      const saved = await page.evaluate(() => window.lab.save());
      const loaded = await page.evaluate(() => window.lab.load());
      assert.deepEqual(loaded, saved.checkpoint, 'Load changed authoritative saved state');
      assert.equal(
        (await observation()).ui.drag.source ?? null,
        null,
        'Load restored physical drag',
      );
      await page.mouse.up();
      assert.deepEqual(kinds(await commit()), [], 'Pre-load capture delivered into restored state');
      await start();
      await page.mouse.up();
      assert.deepEqual(kinds(await commit()), ['drop'], 'New drag failed after load');
      assert.equal((await delivered())[0].target, id(2));
      assert.equal(
        await page.evaluate(() => window.lab.overlap()),
        id(4),
        'Same-z paint order changed after lower-UUID DOM recreation',
      );
      await page.mouse.move(70, 70);
      await page.mouse.down();
      assert.equal(
        (await observation()).ui.drag.source,
        id(4),
        'Rust hit owner differs from the painted same-z source',
      );
      await page.mouse.move(300, 80, { steps: 4 });
      await page.mouse.up();
      assert.deepEqual(kinds(await commit()), ['start', 'move', 'drop']);
      assert.equal((await delivered()).at(-1).source, id(4));
      assert.equal((await delivered()).at(-1).target, id(2));
      assert.deepEqual((await observation()).errors, []);
      assert.deepEqual(errors, []);
      report.runs.push({
        backend,
        passed: true,
        paint,
        checks: [
          'drag source keyboard/pointer focus without synthetic game actions',
          'real pointer threshold and capture',
          'accepted item target',
          'incompatible target cancellation',
          'modal interruption and queued commit rejection/recovery',
          'lifetime replacement and detached events',
          'focus-loss cancellation',
          'exact save/load and fresh capture',
          'same-z UUID paint/hit agreement after DOM recreation',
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
