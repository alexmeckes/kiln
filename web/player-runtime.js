// Runtime-only helpers shared by the exported player and evidence capture.
// No project service, source editing or Studio modules are imported here.
export async function loadRenderAssets(
  renderer,
  simulation,
  assetUrl = (id) => `./assets/${id}`,
  options = {},
) {
  const checkCurrent = () => {
    if (options.signal?.aborted || (options.isCurrent && !options.isCurrent()))
      throw new DOMException('The runtime installation was superseded', 'AbortError');
  };
  checkCurrent();
  const groups = [
    [JSON.parse(renderer.missing_assets(simulation)), 'import_glb'],
    [JSON.parse(renderer.missing_textures(simulation)), 'import_texture'],
  ];
  for (const [ids, method] of groups) {
    for (const id of ids) {
      if (!/^[0-9a-f]{64}$/.test(id)) throw new Error('Invalid content-addressed render asset');
      checkCurrent();
      const bytes = await loadAssetBytes(id, assetUrl(id), options.signal);
      checkCurrent();
      const metadata = JSON.parse(renderer[method](id, new Uint8Array(bytes)) || '{}');
      options.onImport?.({
        id,
        kind: method === 'import_glb' ? 'mesh' : 'texture',
        metadata,
        bytes: bytes.byteLength,
      });
    }
  }
}

export async function loadAssetBytes(id, url, signal) {
  if (!/^[0-9a-f]{64}$/.test(id)) throw new Error('Invalid content-addressed render asset');
  const response = await fetch(url, { signal });
  if (!response.ok) throw new Error(`Asset ${id.slice(0, 12)} failed to load (${response.status})`);
  const bytes = await readBounded(response, 32 * 1024 * 1024);
  if (!globalThis.crypto?.subtle)
    throw new Error('Asset integrity verification requires HTTPS or localhost');
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  const actual = Array.from(hash, (byte) => byte.toString(16).padStart(2, '0')).join('');
  if (actual !== id) throw new Error(`Asset ${id.slice(0, 12)} failed its SHA256 integrity check`);
  return bytes;
}

// The export manifest pins the complete world read set. Content hashes provide
// package coherence, not authenticity against a party replacing both files.
export async function verifyWorldPayload(bytes, manifest) {
  const entries = manifest.payloads?.filter((entry) => entry.path === 'world.json');
  if (
    manifest.entry_kind !== 'world' ||
    manifest.entry_world !== 'world.json' ||
    entries?.length !== 1 ||
    !/^[0-9a-f]{64}$/.test(entries[0].sha256) ||
    entries[0].bytes !== bytes.byteLength ||
    !/^[0-9a-f]{64}$/.test(manifest.world_revision)
  )
    throw new Error('World export manifest has an invalid payload identity');
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  const actual = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
  if (actual !== entries[0].sha256)
    throw new Error('World payload failed its SHA256 integrity check');
}

export function verifyWorldIdentity(simulation, manifest) {
  if (manifest.entry_kind !== 'world') return;
  const status = sessionStatus(simulation);
  if (
    !simulation.is_world() ||
    status.world_id !== manifest.world_id ||
    status.world_revision !== manifest.world_revision
  )
    throw new Error('World runtime identity differs from the exported manifest');
}

// Host epochs are deliberately outside saves/checkpoints. They invalidate browser
// work after replacement even when a loaded campaign restores older Rust epochs.
export class RuntimeGeneration {
  constructor() {
    this.generation = 0;
    this.controller = null;
  }
  invalidate() {
    this.controller?.abort();
    this.controller = null;
    this.generation++;
  }
  begin(owner) {
    this.invalidate();
    const generation = this.generation;
    const controller = new AbortController();
    this.controller = controller;
    return {
      owner,
      generation,
      signal: controller.signal,
      isCurrent: () => this.generation === generation && !controller.signal.aborted,
    };
  }
}

export function sessionStatus(simulation) {
  return simulation?.session_status_json
    ? JSON.parse(simulation.session_status_json())
    : { phase: 'active', epoch: 0, pending: null, failure: null };
}

export function recoverableTransition(status) {
  return (
    status.phase === 'failed' &&
    !['session_step', 'session_context', 'world_mutated'].includes(status.failure?.code)
  );
}

export function retainRenderAssets(renderer, simulations) {
  if (!renderer?.render_asset_ids || !renderer?.retain_render_assets) return;
  const meshes = new Set(),
    textures = new Set();
  for (const simulation of simulations.filter(Boolean)) {
    const references = JSON.parse(renderer.render_asset_ids(simulation));
    references.meshes.forEach((id) => meshes.add(id));
    references.textures.forEach((id) => textures.add(id));
  }
  renderer.retain_render_assets(JSON.stringify({ meshes: [...meshes], textures: [...textures] }));
}

// Admission is synchronous once bytes are available. draw() validates bindings
// and submits work; it does not prove eventual GPU completion or screen display.
export async function admitPreparedScene({
  owner,
  renderer,
  token,
  assetUrl,
  retained = [],
  onImport,
  onActivated,
  submit = (candidate) => renderer.draw(candidate),
}) {
  const status = sessionStatus(owner);
  if (status.phase !== 'prepared') return false;
  let candidate = owner.take_prepared(status.epoch);
  try {
    retainRenderAssets(renderer, [owner, candidate, ...retained]);
    await loadRenderAssets(renderer, candidate, assetUrl, { ...token, onImport });
    if (!token.isCurrent()) throw new DOMException('Superseded transition', 'AbortError');
    configureGameCamera(renderer, candidate);
    submit(candidate);
    // wasm-bindgen consumes candidate here, including when Rust rejects its ticket.
    const consumed = candidate;
    candidate = null;
    owner.activate_prepared(consumed);
  } catch (error) {
    candidate?.free();
    if (token.isCurrent()) {
      owner.cancel_transition(status.epoch);
      configureGameCamera(renderer, owner);
      retainRenderAssets(renderer, [owner, ...retained]);
    }
    throw error;
  }
  // The Rust commit is irreversible here. Cleanup/device errors must never cancel
  // the old ticket or report that the prior world was retained.
  try {
    onActivated?.();
    retainRenderAssets(renderer, [owner, ...retained]);
  } catch (error) {
    error.transitionCommitted = true;
    throw error;
  }
  return true;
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
