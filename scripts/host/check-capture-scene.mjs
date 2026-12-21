// Admission and real filesystem/exact-state failure boundaries; GPU acceptance
// uses capture-scene itself against an engine-only fixture on each backend.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtemp, mkdir, readFile, writeFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  validateSceneCaptureRequest,
  verifyOriginalScene,
  verifySceneCaptureState,
  runSceneCapture,
} from '../capture-scene.mjs';

const root = await mkdtemp(join(tmpdir(), 'engine-capture-scene-check-'));
try {
  const source = Buffer.from(
    JSON.stringify({ schema_version: 1, id: 'fixture', label: 'Fixture', entities: {} }),
  );
  const scene = join(root, 'scene.json');
  await writeFile(scene, source);
  const request = {
    action: 'preview_scene',
    scene: 'scene.json',
    ticks: 0,
    document_revision: createHash('sha256').update(source).digest('hex'),
    validation_catalog: 'b'.repeat(64),
  };
  validateSceneCaptureRequest(request);
  for (const change of [
    { action: 'preview' },
    { scene: '../scene.json' },
    { scene: '/scene.json' },
    { scene: 'scene.txt' },
    { ticks: 601 },
    { ticks: -1 },
    { ticks: 0.5 },
    { seed: 0x100000000 },
    { document_revision: null },
    { validation_catalog: 'stale' },
    { query_observation: {} },
  ])
    assert.throws(() => validateSceneCaptureRequest({ ...request, ...change }));

  await verifyOriginalScene(scene, source);
  // A formatting-only edit still invalidates the original document byte guard.
  await writeFile(scene, Buffer.concat([source, Buffer.from('\n')]));
  await assert.rejects(verifyOriginalScene(scene, source), /Original scene source changed/);
  await writeFile(scene, source);

  const native = {
    preview: {
      snapshot: { state_hash: 'unchanged', scene: { entities: { id: { value: 1 } } } },
      checkpoint: { state_hash: 'unchanged', value: 0 },
    },
  };
  const observation = {
    snapshot: JSON.stringify(native.preview.snapshot),
    checkpoint: JSON.stringify(native.preview.checkpoint),
  };
  await verifySceneCaptureState(observation, native, { output: root, phase: 'valid' });
  const altered = structuredClone(native.preview.snapshot);
  altered.scene.entities.id.value = 2;
  await assert.rejects(
    verifySceneCaptureState({ ...observation, snapshot: JSON.stringify(altered) }, native, {
      output: root,
      phase: 'altered',
    }),
    /complete native\/Wasm values differ/,
  );
  const difference = JSON.parse(await readFile(join(root, 'altered-snapshot.difference.json')));
  assert.equal(difference.first_difference.path, '/scene/entities/id/value');
  await assert.rejects(
    verifySceneCaptureState(
      { ...observation, checkpoint: '{"state_hash":"unchanged","value":-0}' },
      native,
      { output: root, phase: 'signed-zero' },
    ),
    /complete native\/Wasm values differ/,
  );

  const requestPath = join(root, 'request.json');
  await writeFile(requestPath, JSON.stringify(request));
  const output = join(root, 'existing');
  await mkdir(output);
  await writeFile(join(output, 'retained.txt'), 'Keep original evidence');
  // An existing directory must fail before launching even a supplied executable.
  await assert.rejects(
    runSceneCapture({
      project: root,
      requestPath,
      output,
      engine: process.execPath,
      web: root,
    }),
    { code: 'EEXIST' },
  );
  assert.deepEqual(await readdir(output), ['retained.txt']);
  assert.equal(await readFile(join(output, 'retained.txt'), 'utf8'), 'Keep original evidence');
  for (const options of [
    { width: 2049 },
    { height: 0 },
    { backend: 'auto' },
    { timeoutMs: Infinity },
  ])
    await assert.rejects(runSceneCapture({ ...options }), /Invalid/);
  const runner = fileURLToPath(new URL('../capture-scene.mjs', import.meta.url));
  const help = execFileSync(process.execPath, [runner, '--help'], { cwd: root, encoding: 'utf8' });
  assert.match(help, /Original|original/);
  const missingValue = spawnSync(process.execPath, [runner, '--width'], {
    cwd: root,
    encoding: 'utf8',
  });
  assert.notEqual(missingValue.status, 0);
  assert.match(missingValue.stderr, /--width requires a value/);
  await writeFile(join(root, 'engine.toml'), 'Must never compile this fixture');
  await assert.rejects(
    runSceneCapture({
      project: root,
      requestPath,
      output: join(root, 'manifest-output'),
      engine: process.execPath,
      web: root,
    }),
    /manifest-free fixture/,
  );
  console.log('Scene capture source guards, exact state and fresh-output checks passed.');
} finally {
  await rm(root, { recursive: true, force: true });
}
