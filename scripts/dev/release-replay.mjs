// Admission for a standalone replay of the current release. The regular
// coordinator supplies its own dev build, suite and evidence guards.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { isAbsolute, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { stageReplaySources } from './replay-sources.mjs';
import {
  initVerifiedBindings,
  publicationSummary,
  sha256,
  verifySelectedBuild,
} from '../verify/verify-build-publication.mjs';

const cli = fileURLToPath(
  new URL('../target/debug/engine' + (process.platform === 'win32' ? '.exe' : ''), import.meta.url),
);

function observePair(project) {
  // Single read-only observation returning both declared regression suite and
  // build status without compiling or selecting a publication.
  const result = spawnSync(cli, ['--compact', 'test-suite', '--with-build', '--project', project], {
    encoding: 'utf8',
    timeout: 120000,
    maxBuffer: 16 * 1024 * 1024,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(
      `test-suite --with-build failed. ${(result.stderr || result.stdout).slice(0, 1024)}`,
    );
  }
  const reply = JSON.parse(result.stdout);
  assert.equal(reply.ok, true, 'Unable to read test-suite --with-build');
  const { build, ...suite } = reply.result;
  return { build, suite };
}

function readPair(project, read) {
  if (read) {
    return { build: read(project, 'build-status'), suite: read(project, 'test-suite') };
  }
  return observePair(project);
}

export function requireSelectedRelease(build) {
  const instruction =
    'Select a current release with engine build --profile release --project PROJECT';
  assert.equal(build?.profile, 'release', instruction);
  assert.equal(build.status, 'ready', instruction);
  assert.equal(build.stale, false, instruction);
  assert.equal(build.current_source_hash, build.source_hash, 'Release source changed');
  assert.deepEqual(build.current_identities, build.identities, 'Release identities changed');
}

export function checkReleaseOutput(project, output) {
  const path = relative(project, output);
  assert(
    isAbsolute(path) ||
      path.startsWith('..' + sep) ||
      path === '..' ||
      path.startsWith('.engine' + sep + 'evidence' + sep) ||
      path.startsWith('test-results' + sep),
    'Write replay evidence outside the project or under .engine/evidence/ or test-results/',
  );
}

export async function openReleaseReplay(project, output, read) {
  checkReleaseOutput(project, output);
  const { build, suite } = readPair(project, read);
  requireSelectedRelease(build);
  const publication = await verifySelectedBuild(project, build);
  assert.equal(
    publication.inputs.configuration.profile,
    sha256(JSON.stringify('release')),
    'Publication input index does not describe a release',
  );
  const bindings = await initVerifiedBindings(publication);
  assert.equal(typeof bindings.WasmSimulation, 'function', 'Missing WasmSimulation binding');
  // Passing the authored project to "scenario" can dispatch to a different
  // selection or rebuild if the manifest changes mid-run. Both hosts read the
  // same private inputs, and the selected native worker executes locally.
  const sources = stageReplaySources(project);
  return {
    build,
    suite,
    bindings,
    root: sources.root,
    native: publication.nativePath,
    summary: {
      ...publicationSummary(publication),
      execution_source:
        'Wasm bindings from a private copy of verified bytes, native worker from the verified publication path',
    },
    sources: sources.stats,
    dispose: sources.dispose,
    async verify() {
      const { build: current, suite: currentSuite } = readPair(project, read);
      requireSelectedRelease(current);
      assert.equal(current.build_id, build.build_id, 'Selected release changed during replay');
      assert.equal(current.native, build.native, 'Selected native path changed during replay');
      assert.equal(current.web, build.web, 'Selected web path changed during replay');
      const after = await verifySelectedBuild(project, current);
      assert.equal(after.provenanceHash, publication.provenanceHash, 'Release provenance changed');
      assert.deepEqual(currentSuite, suite, 'Declared suite changed during replay');
      sources.verify();
    },
  };
}

// Simulation identity proves which factory ran. Bind its results to the
// observed scene bytes as well, including every member of a session bundle.
export function verifyReleaseScenario(build, native, request, world, digest) {
  assert.equal(
    native.catalog?.application_identity,
    build.identities.simulation,
    'Native factory differs from the selected release',
  );
  assert.equal(native.requested_ticks, request.ticks, 'Native replay length differs');
  assert.equal(native.seed, request.seed ?? 1, 'Native replay seed differs');
  assert.equal(native.fault, null, 'Unexpected native replay fault');
  assert.match(native.state_hash, /^[a-f0-9]{64}$/, 'Missing native replay digest');
  assert.equal(native.state_hash, native.snapshot.state_hash, 'Native snapshot digest differs');
  assert.equal(native.document_revision, digest(request.path), 'Native scene revision differs');
  if (request.platform) {
    // Only the native mock knows the messages it delivered. A passing replay
    // cannot silently fall back to the authored tape if those inputs are lost.
    const tape = native.resolved_request;
    assert(
      tape && Array.isArray(tape.actions) && !tape.platform,
      'Missing resolved platform input',
    );
    assert.equal(tape.path, request.path, 'Resolved platform scene differs');
    assert.equal(tape.ticks, request.ticks, 'Resolved platform length differs');
    assert.equal(tape.seed ?? 1, request.seed ?? 1, 'Resolved platform seed differs');
  }
  if (request.mode !== 'session') return;
  assert.equal(world?.valid, true, 'World bundle did not pass validation');
  assert.match(world.world_revision, /^[a-f0-9]{64}$/, 'Missing world revision');
  assert(world.world_id && world.bundle, 'Incomplete world bundle');
  for (const key of ['world_id', 'world_revision', 'document_revision', 'scenes']) {
    assert.deepEqual(native[key], world[key], 'Native world differs at ' + key);
  }
  assert(Array.isArray(world.scenes) && world.scenes.length > 0, 'Empty world bundle');
  for (const scene of world.scenes) {
    assert.equal(
      scene.document_revision,
      digest(scene.path),
      'World member changed at ' + scene.path,
    );
  }
}
