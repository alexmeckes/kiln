// A real project debugger bundle must render, while state/asset tampering fails.
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir, mkdtemp, cp, rm, access } from 'node:fs/promises';
import { execFileSync, spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { randomUUID } from 'node:crypto';
import { argumentsMap } from './performance-browser.mjs';

const options = argumentsMap();
assert.ok(options.has('project') && options.has('output'), 'Use --project DIR --output NEW_DIR');
const project = resolve(String(options.get('project')));
const output = resolve(String(options.get('output')));
const root = fileURLToPath(new URL('../', import.meta.url));
const temporary = await mkdtemp(join(tmpdir(), 'engine-capture-proof-'));
await mkdir(output, { recursive: true });
const requestPath = join(temporary, 'request.json');
const checks = [];
let session;
async function debug(request) {
  await writeFile(requestPath, JSON.stringify(request));
  const response = JSON.parse(
    execFileSync(
      join(root, 'target/debug/engine'),
      ['debug', '--project', project, '--request', requestPath],
      { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024, timeout: 60000 },
    ),
  );
  assert.equal(response.ok, true, JSON.stringify(response));
  return response.result;
}
function control() {
  return {
    session_id: session.identity.session_id,
    token: session.token,
    generation: session.identity.generation,
    expected_tick: session.identity.tick,
    request_id: randomUUID(),
  };
}
function capture(bundle, name) {
  return spawnSync(
    process.execPath,
    [
      join(root, 'scripts/capture-debug-session.mjs'),
      '--bundle',
      bundle,
      '--output',
      join(output, name),
      '--backend',
      String(options.get('backend') || 'webgl'),
      ...(options.has('software') ? ['--software'] : []),
    ],
    { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024, timeout: 180000 },
  );
}
async function absent(path) {
  return access(path).then(
    () => false,
    () => true,
  );
}
try {
  const scenePath = String(options.get('scene') || 'scenes/main.scene.json');
  session = await debug({
    operation: 'start',
    request_id: randomUUID(),
    path: scenePath,
    seed: 17,
  });
  session.token = session.control_token;
  const token = session.token;
  session = await debug({ operation: 'step', control: control(), ticks: 30, actions: [] });
  session.token = token;
  assert.equal(session.passed, true);
  const saved = await debug({ operation: 'bundle', session_id: session.identity.session_id });
  const good = capture(saved.artifact, 'verified');
  assert.equal(good.status, 0, good.stderr || good.stdout);
  const record = JSON.parse(await readFile(join(output, 'verified/capture.json'), 'utf8'));
  assert.deepEqual(record.identity, session.identity);
  checks.push(
    'real native debugger checkpoint restores and renders at the identical Wasm tick/hash',
  );

  const bundle = JSON.parse(await readFile(saved.artifact, 'utf8'));
  const changedState = structuredClone(bundle);
  changedState.identity.state_hash = '0'.repeat(64);
  const badState = join(temporary, 'bad-state.json');
  await writeFile(badState, JSON.stringify(changedState));
  const rejectedState = capture(badState, 'rejected-state');
  assert.notEqual(rejectedState.status, 0);
  assert.match(rejectedState.stderr, /Pinned checkpoint state\/hash mismatch/);
  assert.ok(await absent(join(output, 'rejected-state/capture.png')));
  assert.ok(await absent(join(output, 'rejected-state/capture.json')));
  checks.push('incorrect pinned state hash fails before creating an image or success receipt');

  const assetIds = [];
  for (const entity of Object.values(bundle.scene.entities)) {
    for (const [type, field] of [
      ['engine.mesh@1', 'asset'],
      ['engine.material@1', 'color_texture'],
      ['engine.sprite@1', 'texture'],
      ['engine.tilemap@1', 'texture'],
    ]) {
      const id = entity.components[type]?.[field];
      if (id) assetIds.push(id);
    }
  }
  assert.ok(assetIds.length, 'Capture acceptance requires a game with a rendered content asset');
  const alternate = join(temporary, 'altered-project');
  await cp(join(project, 'assets'), join(alternate, 'assets'), { recursive: true });
  // The extensionless content URL takes precedence in the isolated capture server.
  for (const id of assetIds)
    await writeFile(join(alternate, 'assets', id), new Uint8Array([1, 2, 3]));
  const badAssets = join(temporary, 'bad-assets.json');
  await writeFile(badAssets, JSON.stringify({ ...bundle, project_root: alternate }));
  const rejectedAssets = capture(badAssets, 'rejected-assets');
  assert.notEqual(rejectedAssets.status, 0);
  assert.match(rejectedAssets.stderr, /SHA256 integrity check/);
  assert.ok(await absent(join(output, 'rejected-assets/capture.png')));
  assert.ok(await absent(join(output, 'rejected-assets/capture.json')));
  checks.push('changed asset bytes under unchanged content IDs fail before screenshot publication');
  await writeFile(
    join(output, 'checks.json'),
    JSON.stringify({ ok: true, identity: session.identity, checks }, null, 2) + '\n',
  );
  console.log(JSON.stringify({ ok: true, output, checks }, null, 2));
} finally {
  if (session) await debug({ operation: 'stop', control: control() });
  await rm(temporary, { recursive: true, force: true });
}
