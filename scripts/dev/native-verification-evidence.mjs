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
  const excluded = new Set([
    'target',
    'node_modules',
    'exports',
    'dist',
    'pkg',
    'test-results',
    '__pycache__',
  ]);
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

function readPinnedJson(path, digest, limit, remaining = Infinity) {
  const stat = lstatSync(path);
  assert(stat.isFile() && stat.size <= limit, 'Native evidence must be an ordinary bounded file');
  assert(stat.size <= remaining, 'Native evidence exceeds 512 MiB');
  const bytes = readFileSync(path);
  assert.equal(bytes.length, stat.size, 'Native evidence size changed');
  assert.equal(evidenceHash(bytes), digest, 'Native evidence digest changed');
  return { value: JSON.parse(bytes), size: bytes.length };
}

function requireFullResult(result, request) {
  assert.equal(result?.passed, true);
  assert(result.snapshot, 'Native evidence needs a complete snapshot');
  assert.deepEqual(request.response, { mode: 'full' });
  if (request.checkpoint_at != null) {
    assert.equal(result.continuation?.passed, true);
    assert.equal(result.continuation.checkpoint_at, request.checkpoint_at);
    assert(result.continuation.save && result.continuation.restored_snapshot);
  }
}

export function loadNativeEvidence(options) {
  return loadEvidence(options, (result) => result);
}

// The Rust test coordinator needs assertion verdicts and their provenance.
// Admit every snapshot and continuation before releasing their large payloads.
export function loadNativeVerdicts(options) {
  return loadEvidence(options, (result) => ({ passed: result.passed }));
}

function loadEvidence({ path, digest, build, suite, nativeSha256, project }, retainResult) {
  if (!path && !digest) return { find: () => null, verifySources: () => {} };
  assert(path && /^[a-f0-9]{64}$/.test(digest), 'Native evidence requires its coordinator digest');
  let total = 0;
  function read(file, hash, limit) {
    const { value, size } = readPinnedJson(file, hash, limit, 512 * 1024 * 1024 - total);
    total += size;
    return value;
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
  // A different executable is a legitimate miss, even if source identities match.
  // Never accept merely similar behavior, compiler flags or snapshot hashes.
  const compatible =
    index.source_hash === build.source_hash && index.native_sha256 === nativeSha256;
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
      const scenario = request.cases[i].scenario;
      requireFullResult(row.result, scenario);
      // Keep every admitted ID for the completeness check, even for a publication miss.
      cases.set(
        row.id,
        compatible
          ? {
              request: scenario,
              result: retainResult(row.result),
              evidence: { batch: batch.result, id: row.id, sha256: batch.result_sha256 },
            }
          : null,
      );
    }
  }
  assert.deepEqual(
    [...cases.keys()],
    index.cases.map((row) => row.id),
    'Incomplete native evidence',
  );
  return {
    sources: index.sources,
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
      return found && isDeepStrictEqual(found.request, request) ? found : null;
    },
  };
}

// The declared-test stage executes the selected publication on early-feedback misses.
// Each attachment is consumed separately, so its complete result can be released after
// the case. Only coordinator-pinned, generated filenames within this test run are used.
export function loadDeclaredTestEvidence({
  path,
  digest,
  project,
  build,
  suite,
  nativeSha256,
  sources,
}) {
  if (!path && !digest) return { find: () => null, verifySources: () => {} };
  assert(
    path && /^[a-f0-9]{64}$/.test(digest),
    'Declared test evidence requires its coordinator digest',
  );
  const report = readPinnedJson(path, digest, 16 * 1024 * 1024).value;
  assert.equal(report.passed, true);
  assert.equal(report.rust_tests, 'passed');
  assert.equal(report.suite_id, suite.suite_id);
  assert.equal(report.evidence_inputs.manifest_revision, suite.manifest_revision);
  assert.deepEqual(
    report.tests.map(({ path, revision }) => [path, revision]),
    suite.cases.map(({ path, revision }) => [path, revision]),
    'Declared test evidence suite changed',
  );
  const inputs = report.evidence_inputs;
  const verifySources = () =>
    assert.deepEqual(
      sourceInventory(project),
      inputs.sources,
      'Declared test evidence authored sources changed',
    );
  if (sources)
    assert.deepEqual(inputs.sources, sources, 'Declared test evidence authored sources changed');
  else verifySources();
  const compatible =
    report.build_id === build.build_id &&
    inputs.source_hash === build.source_hash &&
    inputs.native_sha256 === nativeSha256;
  const rows = new Map(report.tests.map((row, index) => [row.path, { row, index }]));
  return {
    // When provided, the earlier inventory is already rechecked by the caller after replay.
    verifySources: sources ? () => {} : verifySources,
    find(item, request) {
      const selected = rows.get(item.path);
      if (
        !compatible ||
        !selected ||
        selected.row.revision !== item.revision ||
        !selected.row.executed_evidence
      )
        return null;
      const { row, index } = selected;
      assert.equal(row.native_reused, false);
      assert.equal(row.result.passed, true);
      const resultFile = `case-${index}.json`;
      const actual = readPinnedJson(
        join(dirname(path), `case-${index}-request.json`),
        row.executed_evidence.request_sha256,
        8 * 1024 * 1024,
      ).value;
      if (!isDeepStrictEqual(actual, request)) return null;
      const hash = row.executed_evidence.result_sha256;
      const envelope = readPinnedJson(
        join(dirname(path), resultFile),
        hash,
        256 * 1024 * 1024,
      ).value;
      assert.equal(envelope.ok, true);
      requireFullResult(envelope.result, actual);
      return {
        result: envelope.result,
        evidence: { stage: 'test', file: resultFile, sha256: hash },
      };
    },
  };
}
