// Preserve the full native/Wasm result on disk. Only the scenes and named
// checkpoints cross the browser boundary on each page load.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { resolve } from 'node:path';
import { readSnapshot } from './verification-snapshots.mjs';

export function collectionProofHash(json) {
  return createHash('sha256').update(json).digest('hex');
}

export function collectionBrowserInputs(directory) {
  const parity = readSnapshot(resolve(directory, 'report.json'));
  assert.equal(parity.passed, true, 'The native/Wasm collections check must pass first');
  // Older proofs contain a plain native.json with no storage metadata.
  const encoding = parity.snapshot_storage?.encoding ?? 'identity';
  assert.ok(['identity', 'gzip'].includes(encoding), 'Unsupported collection proof encoding');
  const proof = readSnapshot(
    resolve(directory, encoding === 'gzip' ? 'native.json.gz' : 'native.json'),
  );
  assert.equal(proof.passed, true, 'Expected a passing native collection trace');
  const original = JSON.stringify(proof);
  const digest = collectionProofHash(original);
  if (parity.snapshot_storage || parity.proof_sha256 !== undefined) {
    assert.equal(digest, parity.proof_sha256, 'Native trace changed after collections parity');
  }
  const { cases, scope, passed, ...inputs } = proof;
  return { digest, bytes: Buffer.byteLength(original), payload: JSON.stringify(inputs) };
}
