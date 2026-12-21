// Check both complete publications before running either factory. A second build
// ID can represent an editor-only edit that reused the exact same executables.
import assert from 'node:assert/strict';
import { basename, resolve } from 'node:path';
import { sha256, verifyBuildPublication } from '../verify/verify-build-publication.mjs';
export { initVerifiedBindings } from '../verify/verify-build-publication.mjs';

export async function verifySignalRelease(directory, provenanceHash) {
  const release = await verifyBuildPublication({
    webRoot: resolve(directory, 'web'),
    buildId: basename(resolve(directory)),
    provenanceHash,
  });
  assert.equal(release.provenance.application, 'Signal Run');
  assert.equal(release.provenance.profile, 'release');
  return release;
}

// Cargo reads settings such as target rustflags and opt-level from ancestor
// files. The SDK fingerprints those separately from the environment.
function cargoConfiguration(inputs) {
  const files = Object.entries(inputs.files).filter(([path]) => path.startsWith('cargo_config/'));
  for (const [path, digest] of files) assert.match(digest, /^[a-f0-9]{64}$/, path);
  return Object.fromEntries(files);
}

export function checkSignalPair(before, after, native) {
  assert.notEqual(before.buildId, after.buildId, 'Expected distinct publications');
  assert.notEqual(before.wasmHash, after.wasmHash, 'Both publications reuse the same Wasm');
  if (native)
    assert.notEqual(
      before.nativeHash,
      after.nativeHash,
      'Both publications reuse the same native executable',
    );
  const a = before.provenance;
  const b = after.provenance;
  assert.deepEqual(a.profile_overrides, b.profile_overrides, 'Different release profile overrides');
  assert.equal(
    a.native_capture ?? false,
    b.native_capture ?? false,
    'Different native capture settings',
  );
  // The inputs, unlike descriptive provenance, are part of the content address.
  // Job count affects compilation concurrency, not the requested code generation.
  const left = before.inputs.configuration;
  const right = after.inputs.configuration;
  assert.equal(left.profile, sha256(JSON.stringify('release')), 'Expected release profile input');
  assert.ok(Object.hasOwn(left, 'toolchain'), 'Expected a pinned toolchain');
  assert.deepEqual(
    cargoConfiguration(before.inputs),
    cargoConfiguration(after.inputs),
    'Different Cargo configuration files',
  );
  for (const name of new Set([...Object.keys(left), ...Object.keys(right)])) {
    if (name === 'environment/CARGO_BUILD_JOBS') continue;
    assert.equal(left[name], right[name], 'Different build configuration: ' + name);
    assert.match(left[name], /^[a-f0-9]{64}$/, 'Expected a configuration digest for ' + name);
  }
}
