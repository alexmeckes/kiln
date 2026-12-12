import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { gzipSync, gunzipSync } from 'node:zlib';

// Poll one required component between full comparisons. Only older bindings
// fall back to a complete single-scene snapshot. A failed read must surface.
export function componentReader(simulation, entity, name) {
  const direct = typeof simulation.component_json === 'function';
  const stats = {
    method: direct ? 'component_json' : 'state_json',
    component_reads: 0,
    fallback_snapshots: 0,
    comparisons: 0,
  };
  const label = entity + '/' + name;
  function fromSnapshot(snapshot) {
    const value = snapshot.scene.entities[entity]?.components[name];
    assert.notEqual(value, undefined, 'Missing component ' + label);
    return value;
  }
  function read() {
    if (!direct) {
      stats.fallback_snapshots++;
      return fromSnapshot(JSON.parse(simulation.state_json()));
    }
    const encoded = simulation.component_json(entity, name);
    assert.notEqual(encoded, undefined, 'Missing component ' + label);
    stats.component_reads++;
    return JSON.parse(encoded);
  }
  function check(snapshot) {
    const expected = fromSnapshot(snapshot);
    if (direct) {
      assert.deepEqual(read(), expected, 'Component differs from full snapshot at ' + label);
      stats.comparisons++;
    }
    return expected;
  }
  return { read, check, fromSnapshot, stats };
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
    const json = Buffer.from(JSON.stringify(value, null, 2) + '\n');
    const payload = gzip ? gzipSync(json, { level: 1 }) : json;
    const output = gzip ? path + '.gz' : path;
    writeFileSync(output, payload, { flag: 'wx' });
    stats.files++;
    stats.json_bytes += json.length;
    stats.stored_bytes += payload.length;
    return output;
  }
  return { stats, write };
}

export function readSnapshot(path) {
  const bytes = readFileSync(path);
  const json = path.endsWith('.gz') ? gunzipSync(bytes) : bytes;
  return JSON.parse(json.toString('utf8'));
}
