// Orchestration contract only; the public batch proof covers actual Rust layouts.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, writeFile, readFile, rm, mkdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const root = await mkdtemp(join(tmpdir(), 'engine-ui-batch-'));
try {
  const engineScript = `#!/usr/bin/env node
const fs = require('node:fs');
const args = process.argv.slice(2);
if (!args.includes('--compact-json')) throw new Error('UI queries must use compact transport');
const project = args[args.indexOf('--project') + 1];
const mode = fs.readFileSync(project + '/mode', 'utf8');
const body = JSON.parse(fs.readFileSync(args[args.indexOf('--request') + 1], 'utf8'));
const result = query => ({ path: query.scene, scope: 'authored_ui_without_startup',
  document_revision: mode === 'overflow-stale' ? 'changed' : 'original', validation_catalog: 'catalog',
  layout: { viewport: query.viewport, elements: {}, diagnostics: mode === 'broken' ? [{ code: 'ui_clipped', entity: 'panel' }] : [] }, input: null });
if (args[0] === 'ui-layout-batch') {
  if (body.queries.length > 16) throw new Error('Unbounded request');
  if (mode === 'transport-overflow' && body.queries.length > 1) {
    fs.writeSync(1, JSON.stringify({ok:true,padding:'x'.repeat(17 * 1024 * 1024)}));
    process.exit(0);
  }
  if (mode.startsWith('overflow') || mode === 'stale') {
    console.log(JSON.stringify({ok:false,error:{code:mode === 'stale' ? 'ui_batch_scene_changed' : 'ui_batch_response_limit'}}));
    process.exit(1);
  }
  console.log(JSON.stringify({ok:true,result:{scope:'authored_ui_without_startup',results:body.queries.map(item => result(item.query))}}));
} else console.log(JSON.stringify({ok:true,result:result(body)}));
if (mode === 'process-failure') process.exit(1);
`;
  let engine;
  if (process.platform === 'win32') {
    const scriptPath = join(root, 'engine.cjs');
    engine = join(root, 'engine.cmd');
    await writeFile(scriptPath, engineScript);
    await writeFile(engine, `@"${process.execPath}" "${scriptPath}" %*\r\n`);
  } else {
    engine = join(root, 'engine');
    await writeFile(engine, engineScript, { mode: 0o755 });
  }
  const discovery = join(root, 'discovery.json');
  const policy = join(root, 'policy.json');
  await writeFile(
    discovery,
    JSON.stringify({
      result: {
        scenes: ['a', 'b'].map((path) => ({ path, valid: true, document_revision: 'original' })),
      },
    }),
  );
  await writeFile(
    policy,
    JSON.stringify({ viewports: Array.from({ length: 9 }, (_, n) => [400 + n, 300]) }),
  );
  for (const mode of [
    'normal',
    'overflow',
    'stale',
    'overflow-stale',
    'broken',
    'process-failure',
    'transport-overflow',
  ]) {
    const project = join(root, mode);
    await mkdir(project);
    await writeFile(join(project, 'mode'), mode);
    const output = join(root, `${mode}-output`);
    let succeeded = true;
    try {
      execFileSync(
        process.execPath,
        [
          resolve('scripts/verify/verify-ui.mjs'),
          '--project',
          project,
          '--engine',
          engine,
          '--discovery',
          discovery,
          '--policy',
          policy,
          '--output',
          output,
        ],
        { stdio: 'pipe', timeout: 30000 },
      );
    } catch (error) {
      succeeded = false;
      assert.equal(error.status, 1);
    }
    const report = JSON.parse(await readFile(join(output, 'report.json'), 'utf8'));
    assert.equal(
      succeeded,
      ['normal', 'overflow', 'transport-overflow'].includes(mode),
      JSON.stringify({ mode, report }),
    );
    assert.equal(report.passed, succeeded);
    if (succeeded || mode === 'broken') {
      assert.equal(report.cases.length, 18);
      const layout = await readFile(report.cases[0].evidence, 'utf8');
      assert.equal(layout, JSON.stringify(JSON.parse(layout)) + '\n');
      assert.equal(report.cases[0].scene, 'a');
      assert.equal(report.cases[17].scene, 'b');
      if (mode === 'normal' || mode === 'broken') assert.equal(report.query_processes, 2);
      if (mode === 'broken') assert(report.cases.every((item) => !item.passed));
    } else {
      assert.equal(report.cases.length, 0);
      if (mode === 'stale') assert.equal(report.query_processes, 1, 'Stale guards must not retry');
    }
  }
  console.log('UI verifier batching, capacity fallback, stale guards and failure policy passed');
} finally {
  await rm(root, { recursive: true, force: true });
}
