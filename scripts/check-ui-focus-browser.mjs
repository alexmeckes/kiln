// Real browser input against the SDK runtime. Native fixture checkpoints supply
// scope changes; this harness authors no game callbacks or alternate UI solver.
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
const id = (n) => `43000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const html = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css"><style>html,body{margin:0;width:100%;height:100%;overflow:hidden}</style><canvas id="canvas"></canvas><div id="game-ui"></div><script type="module">
import init,{initialize,WasmSimulation,ArenaRenderer} from '/pkg/engine_web.js';
import {GameHost} from '/game-host.js';
import {resizeRenderer,loadRenderAssets} from '/player-runtime.js';
window.errors=[];window.ready=(async()=>{await init();initialize();const proof=await(await fetch('/proof.json')).json();const source=JSON.stringify(proof.scene);const sim=new WasmSimulation(source,17);const canvas=document.getElementById('canvas');const renderer=await ArenaRenderer.create(canvas,new URL(location.href).searchParams.get('backend'));const host=new GameHost(canvas,document.getElementById('game-ui'),{onError:e=>window.errors.push(String(e))});host.audioEnabled=false;host.configure(proof.scene);await loadRenderAssets(renderer,sim);const draw=()=>{resizeRenderer(canvas,renderer,1);renderer.draw(sim);host.update(JSON.parse(sim.game_host_state_json()),{simulation:sim,running:true,playing:true,camera:JSON.parse(renderer.camera_json())});};draw();let saved;window.lab={stage:name=>{sim.restore_checkpoint(JSON.stringify(proof.phases.find(p=>p.name===name).checkpoint));draw();},observation:()=>({ui:host.uiState(),state:JSON.parse(sim.state_json()),errors:window.errors}),input:()=>host.input(sim),commit:()=>{const input=host.input(sim);sim.action_step(1,JSON.stringify(input));draw();return input;},save:()=>{saved=sim.save_game('Modal fixture');return JSON.parse(saved);},load:()=>{sim.load_game(saved);host.configure(proof.scene);draw();return JSON.parse(sim.checkpoint_json());}};return true;})();window.ready.catch(()=>{});
</script>`;
let server, browser;
const report = {
  passed: false,
  wasm_sha256: createHash('sha256')
    .update(await readFile(resolve(root, 'web/pkg/engine_web_bg.wasm')))
    .digest('hex'),
  proof_sha256: createHash('sha256').update(JSON.stringify(proof)).digest('hex'),
  runs: [],
  scope:
    'Real browser keyboard/pointer widget input on WebGPU/WebGL. Native-produced checkpoints drive scope changes; no game rules, physical gamepad or mobile claim.',
};
try {
  server = await staticServer(resolve(root, 'web'), {
    compression: false,
    routes: new Map([
      ['/focus.html', { body: html, type: 'text/html' }],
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
      await page.goto(`${server.url}/focus.html?backend=${backend}`);
      await page.evaluate(() => window.ready);
      const observation = () => page.evaluate(() => window.lab.observation());
      const focused = async (expected) => assert.equal((await observation()).ui.focused, expected);
      await page.keyboard.press('Tab');
      await focused(id(1));
      await page.evaluate(() => window.lab.stage('outer'));
      await focused(id(11));
      await page.mouse.click(80, 40);
      await focused(id(11));
      let input = await page.evaluate(() => window.lab.input());
      assert.equal(input.actions?.dash || 0, 0, 'Background button blocked');
      await page.keyboard.press('Escape');
      await focused(id(11));
      await page.evaluate(() => window.lab.stage('inner'));
      await focused(id(21));
      await page.keyboard.press('Tab');
      await focused(id(22));
      await page.keyboard.press('Tab');
      await focused(id(21));
      await page.mouse.click(510, 260);
      input = await page.evaluate(() => window.lab.commit());
      assert.ok(
        input.messages?.some((m) => m.entity === id(22)),
        'Inside widget edit delivered',
      );
      await page.mouse.click(80, 100);
      input = await page.evaluate(() => window.lab.input());
      assert.ok(!input.messages?.some((m) => m.entity === id(2)), 'Covered widget edit blocked');
      await page.screenshot({ path: resolve(output, `${backend}-nested.png`) });
      const saved = await page.evaluate(() => window.lab.save());
      await page.evaluate(() => window.lab.stage('close_inner'));
      await focused(id(11));
      await page.evaluate(() => window.lab.stage('close_outer'));
      await focused(id(1));
      const loaded = await page.evaluate(() => window.lab.load());
      assert.deepEqual(loaded, saved.checkpoint, 'Exact save restored');
      await focused(id(21));
      await page.keyboard.press('Escape');
      await focused(id(21));
      assert.deepEqual((await observation()).errors, []);
      assert.deepEqual(errors, []);
      report.runs.push({
        backend,
        passed: true,
        checks: [
          'nested focus and Tab trap',
          'background pointer/widget blocked',
          'Escape retained modal',
          'inner then outer opener restoration',
          'widget commit',
          'exact save/load with fresh focus',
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
