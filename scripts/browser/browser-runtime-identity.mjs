import assert from 'node:assert/strict';

/** Bind a live Wasm catalog to a separately hash-verified publication.
 * The catalog establishes simulation compatibility, not emitted bytes or which
 * same-simulation editor/renderer publication supplied the running application.
 */
export function assertLoadedApplicationIdentity(observed, publication) {
  assert.match(publication.source_hash, /^[a-f0-9]{64}$/, 'Invalid publication identity');
  assert.match(publication.build_id, /^[a-f0-9]{64}$/, 'Invalid publication build ID');
  const simulationIdentity = publication.identities?.simulation ?? publication.source_hash;
  assert.match(simulationIdentity, /^[a-f0-9]{64}$/, 'Invalid simulation identity');
  assert.equal(
    observed,
    simulationIdentity,
    'Loaded Studio factory differs from the requested publication',
  );
  return {
    application_identity: observed,
    attributed_build_id: publication.build_id,
    scope:
      'Live catalog simulation identity; compatible build ID attributed to hash-verified publication, not measured loaded bytes',
  };
}
