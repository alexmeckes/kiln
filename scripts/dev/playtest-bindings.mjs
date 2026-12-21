// Select an original runtime for offline playtest promotion. Both paths run the
// same replay; only the project path attributes the bindings to a verified build.
import assert from 'node:assert/strict';
import { lstat, readFile } from 'node:fs/promises';
import { join, resolve, win32 } from 'node:path';
import { pathToFileURL } from 'node:url';
import { stageVerifiedWeb, verifyBuildPublication } from '../verify/verify-build-publication.mjs';

export function recordedScenePath(metadata) {
  const path = metadata?.path;
  assert(
    typeof path === 'string' &&
      path.length &&
      !win32.parse(path).root &&
      !path.split(/[\\/]/).some((part) => !part || part === '.' || part === '..'),
    'Capture has no project-relative scene path; supply --path',
  );
  return path;
}

async function loadBindings(pkg) {
  const module = await import(pathToFileURL(join(pkg, 'engine_web.js')));
  module.initSync({ module: await readFile(join(pkg, 'engine_web_bg.wasm')) });
  return module;
}

export async function withPlaytestBindings({ project, pkg, metadata }, replay) {
  if (project === undefined) {
    await replay(await loadBindings(resolve(pkg ?? 'web/pkg')));
    return null;
  }
  const player = metadata?.build;
  const id = player?.build_id ?? metadata?.build_id;
  assert(
    typeof id === 'string' && /^[a-f0-9]{64}$/.test(id),
    'Capture has no original publication ID; supply --pkg with its compatible bindings',
  );
  if (metadata?.build_id != null && player?.build_id != null)
    assert.equal(metadata.build_id, player.build_id, 'Recording publication IDs disagree');
  const root = resolve(project);
  assert(
    (await lstat(join(root, 'engine.toml'))).isFile(),
    '--project requires an engine.toml project',
  );
  const web = join(root, '.engine', 'builds', id, 'web');
  let publication;
  try {
    publication = await verifyBuildPublication({ projectRoot: root, webRoot: web, buildId: id });
  } catch (error) {
    if (error.code === 'ENOENT')
      throw new Error(
        `Original publication ${id} is missing or incomplete in ${root}. Supply --pkg if you retained compatible bindings.`,
        { cause: error },
      );
    throw error;
  }
  if (player?.source_hash != null)
    assert.equal(
      player.source_hash,
      publication.provenance.source_hash,
      'Recording source hash differs from the original publication',
    );
  if (player?.identities != null)
    assert.deepEqual(
      player.identities,
      publication.provenance.identities,
      'Recording identity domains differ from the original publication',
    );
  if (player?.provenance != null)
    assert.deepEqual(
      player.provenance,
      publication.provenance,
      'Recording provenance differs from the original publication',
    );
  const staged = await stageVerifiedWeb(publication);
  try {
    await replay(await loadBindings(join(staged.root, 'pkg')));
    return id;
  } finally {
    await staged.dispose();
  }
}
