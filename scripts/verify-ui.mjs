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
  report.query_processes = 0;
  const cases = discovery.scenes.flatMap((scene) => {
    assert.equal(scene.valid, true, `Invalid scene ${scene.path}`);
    return policy.viewports.map((viewport, index) => ({
      scene,
      viewport,
      device: policy.devices?.[index],
    }));
  });

  async function runQuery(operation, body) {
    const batch = String(report.query_processes++).padStart(4, '0');
    const request = resolve(output, `batch-${batch}-request.json`);
    await writeFile(request, JSON.stringify(body));
    let stdout;
    let processFailed = false;
    try {
      const enginePath = resolve(args.get('engine'));
      const engineArgs = [
        operation,
        '--project',
        resolve(args.get('project')),
        '--request',
        request,
      ];
      const isBatch = process.platform === 'win32' && /\.(cmd|bat)$/i.test(enginePath);
      stdout = execFileSync(
        isBatch ? process.env.ComSpec || 'cmd.exe' : enginePath,
        isBatch ? ['/d', '/c', enginePath, ...engineArgs] : engineArgs,
        {
          encoding: 'utf8',
          timeout,
          maxBuffer: 16 * 1024 * 1024,
        },
      );
    } catch (error) {
      processFailed = true;
      if (operation === 'ui-layout-batch' && error.code === 'ENOBUFS') {
        // Pretty CLI framing can exceed the transport allowance even when the
        // compact Rust result fits. Preserve guards while splitting this case.
        stdout = JSON.stringify({
          ok: false,
          error: {
            code: 'ui_batch_response_limit',
            message: 'Verifier batch transport exceeded 16 MiB',
            details: { source: 'verifier_transport', max_bytes: 16 * 1024 * 1024 },
          },
        });
      } else {
        if (!error.stdout) throw error;
        stdout = error.stdout;
      }
    }
    await writeFile(resolve(output, `batch-${batch}-response.json`), stdout);
    const response = JSON.parse(stdout);
    if (processFailed)
      assert.equal(response.ok, false, 'UI query process failed despite a successful envelope');
    return response;
  }

  async function inspectBatch(items) {
    let response = await runQuery('ui-layout-batch', {
      validation_catalog: catalog,
      queries: items.map(({ scene, viewport, device }) => ({
        query: { scene: scene.path, viewport, ...(device ? { device } : {}) },
        document_revision: scene.document_revision,
      })),
    });
    // Split only capacity failures; never retry a stale observation with new guards.
    if (!response.ok && response.error?.code === 'ui_batch_response_limit' && items.length > 1) {
      const middle = Math.ceil(items.length / 2);
      await inspectBatch(items.slice(0, middle));
      await inspectBatch(items.slice(middle));
      return;
    }
    if (!response.ok && response.error?.code === 'ui_batch_response_limit' && items.length === 1) {
      // Preserve the pre-batch 16 MiB single-query transport allowance. The same
      // original revision/catalog comparisons below still gate this observation.
      const { scene, viewport, device } = items[0];
      const single = await runQuery('ui-layout', {
        scene: scene.path,
        viewport,
        ...(device ? { device } : {}),
      });
      if (single.ok)
        response = { ok: true, result: { scope: single.result.scope, results: [single.result] } };
      else response = single;
    }
    assert.equal(response.ok, true, `UI batch failed: ${JSON.stringify(response.error)}`);
    assert.equal(response.result.scope, 'authored_ui_without_startup');
    assert.equal(response.result.results.length, items.length);
    for (const [index, result] of response.result.results.entries()) {
      const { scene, viewport, device } = items[index];
      const name = String(report.cases.length).padStart(4, '0');
      assert.equal(result.path, scene.path);
      assert.equal(result.scope, 'authored_ui_without_startup');
      assert.equal(
        result.document_revision,
        scene.document_revision,
        `Scene changed: ${scene.path}`,
      );
      assert.equal(typeof result.validation_catalog, 'string');
      catalog ??= result.validation_catalog;
      assert.equal(result.validation_catalog, catalog, 'Application changed during UI inspection');
      if (result.layout.grid) {
        assert(device, 'Grid verification requires explicit surface, scale and pixel_k facts');
        assert.deepEqual(result.layout.viewport, result.layout.grid.viewport);
      } else assert.deepEqual(result.layout.viewport, viewport);
      const check = checkLayout(result.layout, policy);
      const evidence = resolve(output, `${name}-layout.json`);
      await writeFile(evidence, JSON.stringify(result, null, 2) + '\n');
      report.cases.push({
        scene: scene.path,
        viewport,
        ...(device ? { device } : {}),
        ...check,
        evidence,
      });
    }
  }
  for (let start = 0; start < cases.length; start += 16)
    await inspectBatch(cases.slice(start, start + 16));
  report.passed = report.cases.every((item) => item.passed);
} catch (error) {
  report.error = String(error);
}
await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
