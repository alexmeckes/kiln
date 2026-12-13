import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { gzipSync, gunzipSync } from 'node:zlib';

// Poll required values between full comparisons. Only a missing binding
// permits fallback. A failed direct read or decoding error must surface.
export function componentReader(simulation, entity, name) {
  return requiredReader(
    simulation,
    'component',
    entity + '/' + name,
    [entity, name],
    (snapshot) => snapshot.scene.entities[entity]?.components[name],
  );
}

export function resourceReader(simulation, name) {
  return requiredReader(
    simulation,
    'resource',
    name,
    [name],
    (snapshot) => snapshot.resources[name],
  );
}

function requiredReader(simulation, kind, label, args, lookup) {
  const method = kind + '_json';
  const counter = kind + '_reads';
  const direct = typeof simulation[method] === 'function';
  const stats = {
    method: direct ? method : 'state_json',
    [counter]: 0,
    fallback_snapshots: 0,
    comparisons: 0,
  };
  const missing = 'Missing ' + kind + ' ' + label;
  function fromSnapshot(snapshot) {
    const value = lookup(snapshot);
    assert.notEqual(value, undefined, missing);
    return value;
  }
  function read(sharedSnapshot) {
    if (!direct) {
      stats.fallback_snapshots++;
      return fromSnapshot(sharedSnapshot ? sharedSnapshot() : JSON.parse(simulation.state_json()));
    }
    const encoded = simulation[method](...args);
    assert.notEqual(encoded, undefined, missing);
    assert.equal(typeof encoded, 'string', 'Expected JSON text for ' + label);
    stats[counter]++;
    return JSON.parse(encoded);
  }
  function check(snapshot, observed) {
    const expected = fromSnapshot(snapshot);
    if (direct) {
      assert.deepEqual(
        observed === undefined ? read() : observed,
        expected,
        kind + ' differs from full snapshot at ' + label,
      );
      stats.comparisons++;
    }
    return expected;
  }
  return { read, check, fromSnapshot, stats };
}

// One immutable simulation tick only. Once a fallback needs a snapshot,
// share it with all remaining readers. At a capture compare actual polled
// values, and exercise any available direct binding skipped by the fallback.
export function observationFrame(getSnapshot) {
  const polled = new Map();
  let full;
  function snapshot() {
    return (full ??= getSnapshot());
  }
  function read(reader) {
    if (polled.has(reader)) return polled.get(reader);
    if (full !== undefined) return reader.fromSnapshot(full);
    const value = reader.read(snapshot);
    if (full === undefined) polled.set(reader, value);
    return value;
  }
  function check(reader) {
    return reader.check(snapshot(), polled.get(reader));
  }
  return { read, check, snapshot };
}

// Keep reports, input requests, screenshots and action tapes independently
// usable. Only full JSON observations and save traces opt into compression.
export function snapshotWriter(options) {
  const gzip = options.has('gzip-snapshots');
  if (gzip && options.get('gzip-snapshots') !== true) {
    throw new Error('--gzip-snapshots takes no value');
  }
  const stats = { encoding: gzip ? 'gzip' : 'identity', files: 0, json_bytes: 0, stored_bytes: 0 };
  function write(path, value) {
    return writeBytes(path, Buffer.from(JSON.stringify(value, null, 2) + '\n'));
  }
  // Preserve native stdout verbatim, including numeric spelling and partial replies.
  function writeBytes(path, bytes) {
    assert(Buffer.isBuffer(bytes), 'Expected a Buffer of snapshot bytes');
    const payload = gzip ? gzipSync(bytes, { level: 1 }) : bytes;
    const output = gzip ? path + '.gz' : path;
    writeFileSync(output, payload, { flag: 'wx' });
    stats.files++;
    stats.json_bytes += bytes.length;
    stats.stored_bytes += payload.length;
    return output;
  }
  return { stats, write, writeBytes };
}

export function readSnapshot(path, { read = readFileSync, maxOutputLength, expectedHash } = {}) {
  const bytes = read(path);
  const json = path.endsWith('.gz') ? gunzipSync(bytes, { maxOutputLength }) : bytes;
  if (maxOutputLength !== undefined)
    assert(json.length <= maxOutputLength, 'Snapshot exceeds the byte limit');
  if (expectedHash !== undefined)
    assert.equal(
      createHash('sha256').update(json).digest('hex'),
      expectedHash,
      'Snapshot bytes changed: ' + path,
    );
  return JSON.parse(json.toString('utf8'));
}
