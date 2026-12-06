// Candidate-owned UI bitmaps. Weak runtime ownership releases encoded data with
// the candidate; no global URL cache or device completion mutates simulation.
const admitted = new WeakMap();
const MAX_BYTES = 32 * 1024 * 1024;

// Read dimensions before browser decoding can allocate pixels. JPEG scanning is
// bounded by the already bounded encoded body and stops before scan data.
export function uiImageHeader(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (
    bytes.length >= 33 &&
    [137, 80, 78, 71, 13, 10, 26, 10].every((v, i) => bytes[i] === v) &&
    view.getUint32(8) === 13 &&
    view.getUint32(12) === 0x49484452
  ) {
    return { mime: 'image/png', size: [view.getUint32(16), view.getUint32(20)] };
  }
  if (bytes[0] === 255 && bytes[1] === 216) {
    let offset = 2;
    while (offset < bytes.length) {
      if (bytes[offset++] !== 255) break;
      while (bytes[offset] === 255) offset++;
      const marker = bytes[offset++];
      if (marker === 0xda || marker === 0xd9) break;
      if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) continue;
      if (offset + 2 > bytes.length) break;
      const length = view.getUint16(offset);
      if (length < 2 || offset + length > bytes.length) break;
      if ([0xc0, 0xc1, 0xc2].includes(marker) && length >= 8)
        return {
          mime: 'image/jpeg',
          size: [view.getUint16(offset + 5), view.getUint16(offset + 3)],
        };
      offset += length;
    }
  }
  throw new Error('UI images require a supported PNG or JPEG header');
}

export async function prepareUiImages(simulation, assetUrl, { signal } = {}) {
  if (!simulation?.ui_layout) return;
  const report = JSON.parse(
    simulation.ui_layout(JSON.stringify({ viewport: [1024, 768], scroll: {} })),
  );
  const declarations = new Map();
  const add = (texture, size) => {
    if (
      !Array.isArray(size) ||
      size.length !== 2 ||
      size.some((v) => !Number.isInteger(v) || v < 1 || v > 4096) ||
      size[0] * size[1] > 4194304
    )
      throw new Error('UI image dimensions exceed the atlas pixel budget');
    const prior = declarations.get(texture);
    if (prior && prior.some((v, i) => v !== size[i]))
      throw new Error('Conflicting UI image dimensions');
    declarations.set(texture, size);
  };
  const image = (value) => {
    if (value) add(value.texture, value.size);
  };
  const rule = (value) => {
    for (const state of [
      'normal',
      'hover',
      'pressed',
      'focused',
      'disabled',
      'selected',
      'attention',
      'released',
    ])
      image(value?.[state]?.face_image);
  };
  for (const { image: base, collection, visual, text } of Object.values(report.elements)) {
    for (const [texture, size] of Object.entries(collection?.images || {})) add(texture, size);
    image(base);
    if (text?.bitmap) image(text.bitmap);
    for (const paint of Object.values(visual || {})) image(paint?.face_image);
  }
  // Candidate-only complete state observation admits dormant styles/font tables
  // before a game can switch its style name or font at a fixed tick. The compact
  // per-frame device projection intentionally excludes these source tables.
  if (simulation.state_json) {
    const snapshot = JSON.parse(simulation.state_json()),
      scene = snapshot.active?.scene || snapshot.scene;
    for (const entity of Object.values(scene?.entities || {})) {
      const c = entity.components;
      image(c['engine.ui_image@1']);
      image(c['engine.ui_bitmap_font@1']);
      for (const style of Object.values(c['engine.ui_theme@1']?.styles || {})) rule(style);
      rule(c['engine.ui_style@1']?.overrides);
      const p = c['engine.ui_widget@1']?.control?.collection?.presentation;
      rule(p?.style);
      for (const template of p?.buttons || []) rule(template.style);
      for (const item of Object.values(p?.items || {})) {
        image(item.image);
        for (const button of Object.values(item.buttons || {})) {
          image(button.image);
          rule(button.style);
        }
      }
    }
  }
  if (declarations.size > 128) throw new Error('UI exceeds 128 textures');
  const previous = admitted.get(simulation) || new Map();
  const candidate = new Map();
  let decodedBytes = 0,
    encodedBytes = 0;
  for (const [id, size] of declarations) {
    if (!/^[0-9a-f]{64}$/.test(id)) throw new Error('Invalid UI image hash');
    decodedBytes += size[0] * size[1] * 4;
    if (decodedBytes > MAX_BYTES) throw new Error('UI images exceed 32 MiB decoded budget');
    let record = previous.get(id);
    if (!record) {
      const response = await fetch(assetUrl(id), { signal });
      if (!response.ok || !response.body) throw new Error(`UI image unavailable: ${id}`);
      const reader = response.body.getReader();
      const chunks = [];
      let length = 0;
      try {
        while (true) {
          const { value, done } = await reader.read();
          if (done) break;
          length += value.length;
          if (length > 16 * 1024 * 1024 || encodedBytes + length > MAX_BYTES)
            throw new Error('UI images exceed encoded budget');
          chunks.push(value);
        }
      } finally {
        await reader.cancel().catch(() => {});
      }
      const bytes = new Uint8Array(length);
      let offset = 0;
      for (const chunk of chunks) {
        bytes.set(chunk, offset);
        offset += chunk.length;
      }
      const digest = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), (v) =>
        v.toString(16).padStart(2, '0'),
      ).join('');
      if (digest !== id) throw new Error('UI image content hash mismatch');
      const { mime, size: actualSize } = uiImageHeader(bytes);
      if (actualSize.some((v, i) => v !== size[i]))
        throw new Error('UI image dimensions differ from immutable texture');
      // Data URLs do not retain a global Blob registry after a candidate dies.
      const data = await new Promise((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(reader.result);
        reader.onerror = () => reject(reader.error);
        reader.readAsDataURL(new Blob([bytes], { type: mime }));
      });
      const image = new Image();
      image.src = data;
      await image.decode();
      record = { image, url: data, size: [image.naturalWidth, image.naturalHeight], bytes: length };
    }
    if (record.size.some((v, i) => v !== size[i]))
      throw new Error('UI image dimensions differ from immutable texture');
    encodedBytes += record.bytes;
    if (encodedBytes > MAX_BYTES) throw new Error('UI images exceed encoded budget');
    if (signal?.aborted) throw new DOMException('UI image admission superseded', 'AbortError');
    candidate.set(id, record);
  }
  admitted.set(simulation, candidate);
}

export function uiImageUrl(simulation, id) {
  const record = admitted.get(simulation)?.get(id);
  if (!record) throw new Error(`UI image was not admitted: ${id}`);
  return record.url;
}

export function uiImageBitmap(simulation, id) {
  const record = admitted.get(simulation)?.get(id);
  if (!record) throw new Error(`UI image was not admitted: ${id}`);
  return record.image;
}
