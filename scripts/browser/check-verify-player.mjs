// Controlled browser fixtures test the verification harness, not engine rendering.
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const root = await mkdtemp(join(tmpdir(), 'verify-player-'));
const script = fileURLToPath(new URL('../verify-player.mjs', import.meta.url));
async function run(name, readiness, { stuck = false, hook = null, clipped = false, timeout } = {}) {
  const fixture = join(root, name);
  await mkdir(fixture);
  await writeFile(
    join(fixture, 'export-manifest.json'),
    JSON.stringify({
      package_kind: 'standalone_player',
      application_build: { build_id: 'fixture' },
    }),
  );
  await writeFile(join(fixture, 'heartbeat.json'), '{}');
  await writeFile(
    join(fixture, 'index.html'),
    `<div id="error" hidden></div><p>Verifier fixture</p><script>
    let tick = 0;
    setInterval(() => { ${stuck ? '' : 'tick++;'} fetch('./heartbeat.json'); }, 50);
    window.enginePlayer = {
      ready: ${readiness},
      progress: () => ({frames:tick,tick}),
      uiState: () => ({ diagnostics: ${clipped ? "[{entity:'84000000-0000-4000-8000-000000000001',code:'ui_clipped'}]" : '[]'}, elements: {}, viewport:[innerWidth,innerHeight] }),
      snapshot: () => ({fault:null}), report: () => ({tick,build_id:'fixture',backend:{backend:'Gl'}})
    };
  </script>`,
  );
  const output = join(root, name + '-evidence');
  const args = [script, '--export', fixture, '--output', output, '--backend', 'webgl2'];
  if (timeout !== undefined) args.push('--timeout-ms', String(timeout));
  if (hook) {
    const path = join(fixture, 'hook.mjs');
    await writeFile(path, hook);
    args.push('--check', path);
  }
  const child = spawn(process.execPath, args, { stdio: ['ignore', 'ignore', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', (bytes) => {
    stderr += bytes;
  });
  const exit = await new Promise((resolve, reject) => {
    child.on('error', reject);
    child.on('exit', resolve);
  });
  const report = JSON.parse(await readFile(join(output, 'report.json'), 'utf8'));
  assert.equal(exit, report.passed ? 0 : 1, stderr);
  for (const { capture_retries: retries } of report.backends)
    if (retries) console.log(`::notice::verify-player ${name}: ${retries} screenshot retries`);
  return report;
}
const ready = `new Promise(resolve => setTimeout(() => resolve({build_id:'fixture',backend:'Gl'}), 200))`;
try {
  const polling = await run('polling', ready);
  assert.equal(polling.passed, true, JSON.stringify(polling.backends));
  const clipped = await run('clipped-ui', ready, { clipped: true });
  assert.equal(clipped.passed, false);
  assert.equal(clipped.backends[0].ui[0].failures[0].code, 'ui_clipped');
  const rejected = await run('rejected', `Promise.reject(new Error('asset admission failed'))`);
  assert.equal(rejected.passed, false);
  assert.match(rejected.backends[0].error, /asset admission failed/);
  // Only these intentional hangs need short deadlines. Check the failing
  // stage so a slow screenshot cannot masquerade as a successful negative test.
  const stuck = await run('stuck', ready, { stuck: true, timeout: 3000 });
  assert.equal(stuck.passed, false, 'Ready without advancing frames/ticks is not healthy');
  assert.equal(stuck.backends[0].failed_stage, 'progress', stuck.backends[0].error);
  const pending = await run('pending', 'new Promise(() => {})', { timeout: 3000 });
  assert.equal(pending.passed, false);
  assert.equal(pending.backends[0].failed_stage, 'readiness', pending.backends[0].error);
  assert.match(pending.backends[0].error, /readiness.*exceeded/);
  const wrong = await run('wrong-build', `Promise.resolve({build_id:'other',backend:'Gl'})`);
  assert.equal(wrong.passed, false);
  assert.match(wrong.backends[0].error, /different build/);
  const hook = await run('hook', ready, {
    hook: `export async function check(){ return {passed:false}; }`,
  });
  assert.equal(hook.passed, false);
  assert.match(hook.backends[0].error, /Game browser hook reported failure/);
  const switched = await run('hook-build-switch', ready, {
    hook: `export async function check({page}) {
      await page.evaluate(() => { enginePlayer.report = () => ({build_id:'other',backend:{backend:'Gl'}}); });
    }`,
  });
  assert.equal(switched.passed, false);
  assert.match(switched.backends[0].error, /different build/);
  const cancelled = await run('cancelled-request', ready, {
    hook: `export async function check({page}) {
      await page.route('**/cancelled.json', route => route.abort('aborted'));
      await page.evaluate(() => fetch('./cancelled.json').catch(() => {}));
    }`,
  });
  assert.equal(
    cancelled.passed,
    true,
    'An aborted obsolete request is observation, not a failed ready runtime',
  );
  assert.equal(cancelled.backends[0].aborted_requests.length, 1);
  const disconnected = await run('failed-request', ready, {
    hook: `export async function check({page}) {
      await page.route('**/failed.json', route => route.abort('connectionreset'));
      await page.evaluate(() => fetch('./failed.json').catch(() => {}));
    }`,
  });
  assert.equal(disconnected.passed, false, 'Ordinary network failures must still fail');
  assert.match(disconnected.backends[0].error, /Browser exceptions or network failures/);
  console.log(
    'Player verifier: polling readiness, rejected/pending startup, stuck ticks, clipped UI, wrong build and failed hook passed.',
  );
} finally {
  await rm(root, { recursive: true, force: true });
}
