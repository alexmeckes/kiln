// A real project debugger bundle must render, while state/asset tampering fails.
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir, mkdtemp, cp, rm, access } from 'node:fs/promises';
import { execFileSync, spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { randomUUID } from 'node:crypto';
import { argumentsMap, boundedInteger } from './performance-browser.mjs';

const options = argumentsMap();
assert.ok(options.has('project') && options.has('output'), 'Use --project DIR --output NEW_DIR');
const project = resolve(String(options.get('project')));
const output = resolve(String(options.get('output')));
const root = fileURLToPath(new URL('../../', import.meta.url));
const temporary = await mkdtemp(join(tmpdir(), 'engine-capture-proof-'));
await mkdir(output, { recursive: true });
const requestPath = join(temporary, 'request.json');
const checks = [];
const mode = String(options.get('mode') || 'scene');
assert.ok(['scene', 'session'].includes(mode));
const timeoutMs = boundedInteger(options, 'timeout-ms', 5000, 100, 10000);
const ticks = boundedInteger(options, 'ticks', 30, 1, 10000);
let requestIndex = 0;
let session;
async function debug(request) {
  if (['start', 'step', 'replay'].includes(request.operation)) request.timeout_ms = timeoutMs;
  const prefix = `${String(requestIndex++).padStart(2, '0')}-${request.operation}`;
  await writeFile(requestPath, JSON.stringify(request));
  await writeFile(join(output, prefix + '.request.json'), JSON.stringify(request, null, 2) + '\n');
  const response = JSON.parse(
    execFileSync(
      join(root, 'target/debug/engine'),
      ['debug', '--project', project, '--request', requestPath],
      { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024, timeout: 60000 },
    ),
  );
  await writeFile(
    join(output, prefix + '.response.json'),
    JSON.stringify(response, null, 2) + '\n',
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
async function capture(bundle, name) {
  const result = spawnSync(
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
  await writeFile(join(output, name + '.stdout.log'), result.stdout || '');
  await writeFile(join(output, name + '.stderr.log'), result.stderr || '');
  await writeFile(
    join(output, name + '.process.json'),
    JSON.stringify(
      { status: result.status, signal: result.signal, error: result.error?.message },
      null,
      2,
    ) + '\n',
  );
  return result;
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
    mode,
    seed: 17,
  });
  session.token = session.control_token;
  const token = session.token;
  session = await debug({
    operation: 'step',
    control: control(),
    ticks,
    actions: options.has('action') ? [{ actions: { [String(options.get('action'))]: 1 } }] : [],
  });
  session.token = token;
  assert.equal(session.passed, true, JSON.stringify(session));
  if (mode === 'session') {
    assert.ok(session.identity.transition_sequence > 0, 'Capture must cross a scene boundary');
    assert.notEqual(session.identity.active_scene, session.identity.world_id);
    const pinned = structuredClone(session.identity);
    session = await debug({ operation: 'checkpoint', control: control(), name: 'capture' });
    session.token = token;
    session = await debug({
      operation: 'step',
      control: control(),
      ticks: 2,
      actions: [{ actions: { return_hub: 1 } }],
    });
    session.token = token;
    assert.equal(session.passed, true);
    assert.equal(session.identity.active_scene, session.identity.world_id);
    const replay = await debug({ operation: 'replay', session_id: session.identity.session_id });
    assert.equal(replay.passed, true, JSON.stringify(replay));
    session = await debug({ operation: 'restore', control: control(), name: 'capture' });
    session.token = token;
    for (const field of ['tick', 'local_tick', 'active_scene', 'transition_sequence', 'state_hash'])
      assert.equal(session.identity[field], pinned[field], `Restored campaign ${field}`);
    checks.push(
      'cross-scene checkpoint restores the mission and exact session state after hub travel; replay matches',
    );
  }
  const saved = await debug({ operation: 'bundle', session_id: session.identity.session_id });
  const good = await capture(saved.artifact, 'verified');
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
  const rejectedState = await capture(badState, 'rejected-state');
  assert.notEqual(rejectedState.status, 0);
  assert.match(rejectedState.stderr, /Browser state does not match the pinned debugger experiment/);
  assert.ok(await absent(join(output, 'rejected-state/capture.png')));
  assert.ok(await absent(join(output, 'rejected-state/capture.json')));
  checks.push('incorrect pinned state hash fails before creating an image or success receipt');

  const changedSnapshot = structuredClone(bundle);
  const snapshotScene = changedSnapshot.snapshot.active?.scene || changedSnapshot.snapshot.scene;
  snapshotScene.label = 'Evidence differs despite retaining the reported state hash';
  const badSnapshot = join(temporary, 'bad-snapshot.json');
  await writeFile(badSnapshot, JSON.stringify(changedSnapshot));
  const rejectedSnapshot = await capture(badSnapshot, 'rejected-snapshot');
  assert.notEqual(rejectedSnapshot.status, 0);
  assert.match(
    rejectedSnapshot.stderr,
    /Browser state does not match the pinned debugger experiment/,
  );
  assert.ok(await absent(join(output, 'rejected-snapshot/capture.png')));
  assert.ok(await absent(join(output, 'rejected-snapshot/capture.json')));
  checks.push(
    'complete snapshot disagreement fails even when the advertised tick and state hash match',
  );

  const assetIds = [];
  const activeScene = bundle.snapshot.active?.scene || bundle.snapshot.scene;
  for (const entity of Object.values(activeScene.entities)) {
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
  if (assetIds.length) {
    const alternate = join(temporary, 'altered-project');
    await cp(join(project, 'assets'), join(alternate, 'assets'), { recursive: true });
    const buildId = bundle.identity.build_id;
    const alternateBuild = join(alternate, '.engine', 'builds', buildId);
    await cp(join(project, '.engine', 'builds', buildId), alternateBuild, { recursive: true });
    // The extensionless content URL takes precedence in the isolated capture server.
    for (const id of assetIds)
      await writeFile(join(alternate, 'assets', id), new Uint8Array([1, 2, 3]));
    const badAssets = join(temporary, 'bad-assets.json');
    await writeFile(
      badAssets,
      JSON.stringify({
        ...bundle,
        project_root: alternate,
        web_root: join(alternateBuild, 'web'),
      }),
    );
    const rejectedAssets = await capture(badAssets, 'rejected-assets');
    assert.notEqual(rejectedAssets.status, 0);
    assert.match(rejectedAssets.stderr, /SHA256 integrity check/);
    assert.ok(await absent(join(output, 'rejected-assets/capture.png')));
    assert.ok(await absent(join(output, 'rejected-assets/capture.json')));
    checks.push(
      'changed asset bytes under unchanged content IDs fail before screenshot publication',
    );
  } else {
    checks.push('scene uses procedural assets only; content-asset tampering check not applicable');
  }
  await writeFile(
    join(output, 'checks.json'),
    JSON.stringify(
      { ok: true, mode, ticks, timeout_ms: timeoutMs, identity: session.identity, checks },
      null,
      2,
    ) + '\n',
  );
  console.log(JSON.stringify({ ok: true, output, checks }, null, 2));
} catch (error) {
  await writeFile(
    join(output, 'checks.json'),
    JSON.stringify(
      {
        ok: false,
        mode,
        ticks,
        timeout_ms: timeoutMs,
        identity: session?.identity,
        checks,
        failure: String(error.stack || error),
      },
      null,
      2,
    ) + '\n',
  );
  throw error;
} finally {
  if (session) await debug({ operation: 'stop', control: control() });
  await rm(temporary, { recursive: true, force: true });
}
