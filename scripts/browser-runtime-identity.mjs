import assert from 'node:assert/strict';

/** Bind a live Wasm catalog to a separately hash-verified publication.
 * The catalog establishes application source/profile identity, not emitted bytes.
 */
export function assertLoadedApplicationIdentity(observed, publication) {
  assert.match(publication.source_hash, /^[a-f0-9]{64}$/, 'Invalid publication identity');
  assert.match(publication.build_id, /^[a-f0-9]{64}$/, 'Invalid publication build ID');
  assert.equal(
    observed,
    publication.source_hash,
    'Loaded Studio factory differs from the requested publication',
  );
  return {
    application_identity: observed,
    attributed_build_id: publication.build_id,
    scope: 'Live catalog source/profile identity; build ID attributed to hash-verified publication',
  };
}
