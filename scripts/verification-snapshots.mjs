// Keep reports, input requests, screenshots and action tapes independently
// usable. Only full JSON observations and save traces opt into compression.
import { readFileSync, writeFileSync } from 'node:fs';
import { gzipSync, gunzipSync } from 'node:zlib';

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
