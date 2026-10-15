// Authored UI gate for every discovered scene. No startup, edits or source repairs.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { uiPolicy, checkLayout } from './ui-checks.mjs';

const args = new Map();
for (let i = 2; i < process.argv.length; i += 2)
  args.set(process.argv[i].replace(/^--/, ''), process.argv[i + 1]);
for (const key of ['project', 'engine', 'discovery', 'output', 'policy'])
  assert(args.get(key), `Missing --${key}`);
const output = resolve(args.get('output'));
await mkdir(output, { recursive: false });
const report = { passed: false, scope: 'authored_ui_without_startup', cases: [] };
try {
  const timeout = Number(args.get('timeout-ms') ?? 120000);
  assert(Number.isInteger(timeout) && timeout >= 1 && timeout <= 3600000, 'Invalid timeout');
  const policy = uiPolicy(JSON.parse(await readFile(args.get('policy'), 'utf8')));
  report.policy = policy;
  const discovery = JSON.parse(await readFile(args.get('discovery'), 'utf8')).result;
  assert(Array.isArray(discovery.scenes) && discovery.scenes.length > 0, 'No discovered scenes');
  let catalog;
  for (const scene of discovery.scenes) {
    assert.equal(scene.valid, true, `Invalid scene ${scene.path}`);
    for (const viewport of policy.viewports) {
      const name = String(report.cases.length).padStart(4, '0');
      const request = resolve(output, `${name}-request.json`);
      await writeFile(request, JSON.stringify({ scene: scene.path, viewport }));
      const response = JSON.parse(
        execFileSync(
          resolve(args.get('engine')),
          ['ui-layout', '--project', resolve(args.get('project')), '--request', request],
          { encoding: 'utf8', timeout, maxBuffer: 16 * 1024 * 1024 },
        ),
      );
      assert.equal(response.ok, true, `UI query failed for ${scene.path}`);
      const result = response.result;
      assert.equal(result.scope, 'authored_ui_without_startup');
      assert.equal(
        result.document_revision,
        scene.document_revision,
        `Scene changed: ${scene.path}`,
      );
      assert.equal(typeof result.validation_catalog, 'string');
      catalog ??= result.validation_catalog;
      assert.equal(result.validation_catalog, catalog, 'Application changed during UI inspection');
      assert.deepEqual(result.layout.viewport, viewport);
      const check = checkLayout(result.layout, policy);
      const evidence = resolve(output, `${name}-layout.json`);
      await writeFile(evidence, JSON.stringify(result, null, 2) + '\n');
      report.cases.push({ scene: scene.path, viewport, ...check, evidence });
    }
  }
  report.passed = report.cases.every((item) => item.passed);
} catch (error) {
  report.error = String(error);
}
await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
