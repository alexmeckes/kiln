// Read only coordinator-pinned native evidence. This is reuse within verification,
// not an independently trusted cache or a substitute for Wasm execution.
import assert from 'node:assert/strict';
import { readFileSync, lstatSync, readdirSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { createHash } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';

export const evidenceHash = (bytes) => createHash('sha256').update(bytes).digest('hex');

// Same authored-file policy as verification_sources.py. Generated directories
// and hidden task state do not participate; new authored files do participate.
export function sourceInventory(root) {
  const excluded = new Set(['target', 'node_modules', 'exports', 'dist', 'pkg', '__pycache__']);
  const files = [];
  function visit(folder) {
    for (const item of readdirSync(folder, { withFileTypes: true })) {
      if (item.name.startsWith('.') || (item.isDirectory() && excluded.has(item.name))) continue;
      const path = join(folder, item.name),
        stat = lstatSync(path);
      assert(!stat.isSymbolicLink(), 'Symlink in authored sources');
      if (stat.isDirectory()) visit(path);
      else if (stat.isFile()) {
        assert(
          stat.size <= 64 * 1024 * 1024 && files.length < 10000,
          'Authored source inventory exceeds bounds',
        );
        files.push([relative(root, path), evidenceHash(readFileSync(path))]);
      }
    }
  }
  visit(root);
  return Object.fromEntries(files);
}

export function loadNativeEvidence({ path, digest, build, suite, nativeSha256, project }) {
  if (!path && !digest) return { find: () => null, verifySources: () => {} };
  assert(path && /^[a-f0-9]{64}$/.test(digest), 'Native evidence requires its coordinator digest');
  let total = 0;
  function read(file, hash, limit) {
    const stat = lstatSync(file);
    assert(stat.isFile() && stat.size <= limit, 'Native evidence must be an ordinary bounded file');
    total += stat.size;
    assert(total <= 512 * 1024 * 1024, 'Native evidence exceeds 512 MiB');
    const bytes = readFileSync(file);
    assert.equal(evidenceHash(bytes), hash, 'Native evidence digest changed');
    return JSON.parse(bytes);
  }
  const index = read(path, digest, 16 * 1024 * 1024);
  assert(project, 'Native evidence needs its authored-source root');
  assert.deepEqual(
    sourceInventory(project),
    index.sources,
    'Native evidence authored sources changed',
  );
  assert.equal(index.version, 1, 'Unknown native evidence version');
  assert.equal(index.suite_id, suite.suite_id, 'Native evidence suite changed');
  assert.equal(
    index.manifest_revision,
    suite.manifest_revision,
    'Native evidence manifest changed',
  );
  assert.deepEqual(
    index.cases,
    suite.cases.map((item, i) => ({
      id: String(i),
      path: item.path,
      revision: item.revision,
    })),
    'Native evidence declarations changed',
  );
  assert(
    Array.isArray(index.batches) && index.batches.length <= 128,
    'Invalid native evidence batches',
  );
  const cases = new Map();
  const files = new Set();
  function attachment(name, hash) {
    assert(
      typeof name === 'string' && /^[a-z0-9][a-z0-9.-]*$/.test(name),
      'Unsafe native evidence path',
    );
    assert(!files.has(name), 'Duplicate native evidence attachment');
    files.add(name);
    return read(join(dirname(path), name), hash, 256 * 1024 * 1024);
  }
  for (const batch of index.batches) {
    const request = attachment(batch.request, batch.request_sha256);
    const envelope = attachment(batch.result, batch.result_sha256);
    assert.equal(envelope.ok, true, 'Native feedback failed');
    const result = envelope.result;
    assert.equal(result.scope, 'native_feedback_batch');
    assert.equal(result.acceptance, false);
    assert.equal(result.passed, true, 'Native feedback assertions failed');
    assert.equal(result.source_hash, index.source_hash);
    assert.equal(result.native_sha256, index.native_sha256);
    assert(Array.isArray(request.cases) && request.cases.length > 0 && request.cases.length <= 50);
    assert.equal(result.case_count, request.cases.length);
    assert.deepEqual(
      result.cases.map((row) => row.id),
      request.cases.map((row) => row.id),
    );
    for (const [i, row] of result.cases.entries()) {
      assert(!cases.has(row.id), 'Duplicate native evidence case');
      assert.equal(row.outcome, 'passed');
      assert.equal(row.result?.passed, true);
      assert(row.result.snapshot, 'Native evidence needs a complete snapshot');
      const scenario = request.cases[i].scenario;
      assert.deepEqual(scenario.response, { mode: 'full' });
      if (scenario.checkpoint_at != null) {
        assert.equal(row.result.continuation?.passed, true);
        assert.equal(row.result.continuation.checkpoint_at, scenario.checkpoint_at);
        assert(row.result.continuation.save && row.result.continuation.restored_snapshot);
      }
      cases.set(row.id, {
        request: scenario,
        result: row.result,
        evidence: { batch: batch.result, id: row.id, sha256: batch.result_sha256 },
      });
    }
  }
  assert.deepEqual(
    [...cases.keys()],
    index.cases.map((row) => row.id),
    'Incomplete native evidence',
  );
  // A different executable is a legitimate miss, even if source identities match.
  // Never accept merely similar behavior, compiler flags or snapshot hashes.
  const compatible =
    index.source_hash === build.source_hash && index.native_sha256 === nativeSha256;
  return {
    verifySources() {
      assert.deepEqual(
        sourceInventory(project),
        index.sources,
        'Native evidence authored sources changed',
      );
    },
    find(item, request) {
      const declaration = index.cases.find(
        (row) => row.path === item.path && row.revision === item.revision,
      );
      const found = declaration && cases.get(declaration.id);
      return compatible && found && isDeepStrictEqual(found.request, request) ? found : null;
    },
  };
}
