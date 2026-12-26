// Hydrate externalized engine.rig@1 clips_asset files for Node verification scripts.
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { decodeKrig2RigClips, isKrig2RigBytes } from '../../web/player-runtime.js';

export function hydrateRigClips(parsed, assetsDir) {
  const sceneList =
    parsed && parsed.format === 'engine-world' && parsed.scenes && typeof parsed.scenes === 'object'
      ? Object.values(parsed.scenes)
      : parsed && parsed.entities && typeof parsed.entities === 'object'
        ? [parsed]
        : [];
  const rigs = [];
  const ids = new Set();
  for (const scene of sceneList) {
    if (!scene || !scene.entities || typeof scene.entities !== 'object') continue;
    for (const entity of Object.values(scene.entities)) {
      const rig = entity?.components?.['engine.rig@1'];
      if (
        rig &&
        typeof rig === 'object' &&
        rig.clips == null &&
        typeof rig.clips_asset === 'string'
      ) {
        rigs.push(rig);
        ids.add(rig.clips_asset);
      }
    }
  }
  if (ids.size === 0) return parsed;
  const cache = new Map();
  for (const id of ids) {
    if (!/^[0-9a-f]{64}$/.test(id)) throw new Error(`Invalid rig clips_asset id: ${id}`);
    const rigPath = resolve(assetsDir, `${id}.rig`);
    const fallbackPath = resolve(assetsDir, id);
    const filePath = existsSync(rigPath) ? rigPath : fallbackPath;
    if (!existsSync(filePath)) throw new Error(`Rig clips asset ${id} is missing in ${assetsDir}`);
    const bytes = readFileSync(filePath);
    const actual = createHash('sha256').update(bytes).digest('hex');
    if (actual !== id) throw new Error(`Rig clips asset ${id} SHA-256 mismatch (got ${actual})`);
    const asset = isKrig2RigBytes(bytes)
      ? decodeKrig2RigClips(bytes)
      : JSON.parse(bytes.toString('utf8'));
    if (
      !asset ||
      asset.format !== 'engine-rig-clips' ||
      (asset.version !== 1 && asset.version !== 2) ||
      !asset.clips ||
      typeof asset.clips !== 'object'
    ) {
      throw new Error(`Invalid rig clips asset ${id}`);
    }
    cache.set(id, asset.clips);
  }
  for (const rig of rigs) {
    rig.clips = cache.get(rig.clips_asset);
  }
  return parsed;
}

export function hydrateRigClipsJson(jsonText, assetsDir) {
  const parsed = JSON.parse(jsonText);
  const hydrated = hydrateRigClips(parsed, assetsDir);
  return JSON.stringify(hydrated);
}
