// Runtime-only helpers shared by the exported player and evidence capture.
// No project service, source editing or Studio modules are imported here.
export async function loadRenderAssets(renderer, simulation, assetUrl = (id) => `./assets/${id}`) {
  const groups = [
    [JSON.parse(renderer.missing_assets(simulation)), 'import_glb'],
    [JSON.parse(renderer.missing_textures(simulation)), 'import_texture'],
  ];
  for (const [ids, method] of groups) {
    for (const id of ids) {
      if (!/^[0-9a-f]{64}$/.test(id)) throw new Error('Invalid content-addressed render asset');
      const response = await fetch(assetUrl(id));
      if (!response.ok)
        throw new Error(`Asset ${id.slice(0, 12)} failed to load (${response.status})`);
      const bytes = await readBounded(response, 32 * 1024 * 1024);
      if (!globalThis.crypto?.subtle)
        throw new Error('Asset integrity verification requires HTTPS or localhost');
      const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
      const actual = Array.from(hash, (byte) => byte.toString(16).padStart(2, '0')).join('');
      if (actual !== id)
        throw new Error(`Asset ${id.slice(0, 12)} failed its SHA256 integrity check`);
      renderer[method](id, new Uint8Array(bytes));
    }
  }
}

export function resizeRenderer(canvas, renderer, pixelRatio = Math.min(devicePixelRatio || 1, 2)) {
  const bounds = canvas.getBoundingClientRect();
  const maximum = JSON.parse(renderer.capabilities_json()).max_texture_dimension || 8192;
  const width = Math.min(maximum, Math.max(1, Math.round(bounds.width * pixelRatio)));
  const height = Math.min(maximum, Math.max(1, Math.round(bounds.height * pixelRatio)));
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
    renderer.resize(width, height);
  }
}

export function configureGameCamera(renderer, simulation) {
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  renderer.select('');
  // The renderer chooses flat XY framing for sprite/tilemap-only scenes.
  renderer.frame_scene(simulation);
}

export async function readBounded(response, maximum) {
  if (Number(response.headers.get('content-length')) > maximum)
    throw new Error('Runtime asset exceeds its byte limit');
  if (!response.body) throw new Error('Runtime asset has no response body');
  const reader = response.body.getReader();
  const chunks = [];
  let length = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      length += value.byteLength;
      if (length > maximum) throw new Error('Runtime asset exceeds its byte limit');
      chunks.push(value);
    }
  } catch (error) {
    await reader.cancel().catch(() => {});
    throw error;
  }
  const result = new Uint8Array(length);
  let offset = 0;
  for (const chunk of chunks) {
    result.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return result.buffer;
}
