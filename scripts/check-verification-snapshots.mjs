// Retaining smaller observations must preserve the exact JSON, including Unicode.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, statSync, truncateSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';
import { readSnapshot, snapshotWriter } from './verification-snapshots.mjs';

const dir = mkdtempSync(join(tmpdir(), 'engine-snapshot-check-'));
try {
  const path = join(dir, 'evidence.json');
  const value = { label: 'Clock ⏱', state: Array(128).fill({ tick: 42, phase: 'running' }) };
  const plain = snapshotWriter(new Map());
  const packed = snapshotWriter(new Map([['gzip-snapshots', true]]));
  assert.equal(plain.write(path, value), path);
  const gz = packed.write(path, value);
  assert.equal(gz, path + '.gz');
  const original = readFileSync(path);
  assert.equal(original.toString(), JSON.stringify(value, null, 2) + '\n');
  assert.deepEqual(gunzipSync(readFileSync(gz)), original);
  assert.deepEqual(readSnapshot(path), value);
  assert.deepEqual(readSnapshot(gz), value);
  assert.ok(packed.stats.stored_bytes < original.length);
  assert.equal(plain.stats.stored_bytes, original.length);
  assert.throws(() => packed.write(path, {}), { code: 'EEXIST' });
  assert.deepEqual(packed.stats, {
    encoding: 'gzip',
    files: 1,
    json_bytes: original.length,
    stored_bytes: statSync(gz).size,
  });
  assert.throws(() => snapshotWriter(new Map([['gzip-snapshots', 'false']])), /takes no value/);
  truncateSync(gz, 12);
  assert.throws(() => readSnapshot(gz));
} finally {
  rmSync(dir, { recursive: true, force: true });
}
console.log('Plain and gzip snapshot checks passed.');
