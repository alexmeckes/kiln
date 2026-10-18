// Small procedural transfer stress inputs; no game project or external assets.
function gridGlb(side = 200) {
  const vertices = (side + 1) ** 2;
  const positions = new Float32Array(vertices * 3);
  let cursor = 0;
  for (let y = 0; y <= side; y++)
    for (let x = 0; x <= side; x++) {
      positions[cursor++] = (x / side) * 2 - 1;
      positions[cursor++] = (y / side) * 2 - 1;
      positions[cursor++] = 0;
    }
  const indices = new Uint32Array(side * side * 6);
  cursor = 0;
  for (let y = 0; y < side; y++)
    for (let x = 0; x < side; x++) {
      const a = y * (side + 1) + x;
      indices.set([a, a + 1, a + side + 1, a + 1, a + side + 2, a + side + 1], cursor);
      cursor += 6;
    }
  const binary = new Uint8Array(positions.byteLength + indices.byteLength);
  binary.set(new Uint8Array(positions.buffer));
  binary.set(new Uint8Array(indices.buffer), positions.byteLength);
  const document = {
    asset: { version: '2.0' },
    scene: 0,
    scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0 }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0 }, indices: 1 }] }],
    buffers: [{ byteLength: binary.byteLength }],
    bufferViews: [
      { buffer: 0, byteLength: positions.byteLength },
      { buffer: 0, byteOffset: positions.byteLength, byteLength: indices.byteLength },
    ],
    accessors: [
      {
        bufferView: 0,
        componentType: 5126,
        count: vertices,
        type: 'VEC3',
        min: [-1, -1, 0],
        max: [1, 1, 0],
      },
      { bufferView: 1, componentType: 5125, count: indices.length, type: 'SCALAR' },
    ],
  };
  const json = new TextEncoder().encode(JSON.stringify(document));
  const jsonSize = Math.ceil(json.length / 4) * 4;
  const bytes = new Uint8Array(28 + jsonSize + binary.byteLength);
  const header = new DataView(bytes.buffer);
  header.setUint32(0, 0x46546c67, true);
  header.setUint32(4, 2, true);
  header.setUint32(8, bytes.length, true);
  header.setUint32(12, jsonSize, true);
  header.setUint32(16, 0x4e4f534a, true);
  bytes.fill(32, 20, 20 + jsonSize);
  bytes.set(json, 20);
  header.setUint32(20 + jsonSize, binary.byteLength, true);
  header.setUint32(24 + jsonSize, 0x004e4942, true);
  bytes.set(binary, 28 + jsonSize);
  return bytes;
}
const hash = async (bytes) =>
  [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
    .map((v) => v.toString(16).padStart(2, '0'))
    .join('');
const check = (ok, message) => {
  if (!ok) throw new Error(message);
};

export async function checkResourceUploads(renderer, simulation, WasmSimulation) {
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1024;
  const context = canvas.getContext('2d');
  const pixels = context.createImageData(1024, 1024);
  for (let i = 0; i < pixels.data.length; i += 4) {
    pixels.data.set([(i / 4) % 251, Math.floor(i / 4096) % 253, 90, 255], i);
  }
  context.putImageData(pixels, 0, 0);
  const png = new Uint8Array(
    await (await new Promise((resolve) => canvas.toBlob(resolve))).arrayBuffer(),
  );
  const checkpoint = simulation.checkpoint_json();
  const reports = [];
  const inputs = [];
  for (const [kind, bytes] of [
    ['texture', png],
    ['mesh', gridGlb()],
  ]) {
    const id = await hash(bytes);
    inputs.push({ kind, id, bytes });
    const begin = () =>
      kind === 'texture'
        ? renderer.begin_texture_upload(id, bytes)
        : renderer.begin_mesh_upload(id, bytes);
    begin();
    // Invalid budgets must preserve the pending import and reject immediately.
    let rejected = false;
    try {
      renderer.advance_upload(1);
    } catch {
      rejected = true;
    }
    check(rejected, 'Invalid upload budget accepted');
    for (let i = 0; i < 4; i++) renderer.advance_upload(256 * 1024);
    check(!renderer.has_render_asset(kind, id), 'Partial resource became live');
    renderer.cancel_upload();
    check(!renderer.has_render_asset(kind, id), 'Cancelled upload became live');
    begin();
    const turns = [],
      durations = [];
    let metadata;
    while (!metadata) {
      let transferred = 0;
      const start = performance.now();
      for (let step = 0; step < 32 && transferred <= 2 * 1024 * 1024 - 16 * 1024; step++) {
        const receipt = JSON.parse(
          renderer.advance_upload(Math.min(256 * 1024, 2 * 1024 * 1024 - transferred)),
        );
        transferred += receipt.bytes;
        if (receipt.metadata) {
          metadata = JSON.parse(receipt.metadata);
          break;
        }
        check(!renderer.has_render_asset(kind, id), 'Incomplete asset published');
      }
      durations.push(performance.now() - start);
      check(transferred <= 2 * 1024 * 1024, 'Turn exceeded upload byte budget');
      turns.push(transferred);
      renderer.draw(simulation); // The existing scene remains drawable during admission.
      await new Promise(requestAnimationFrame);
      check(turns.length < 256, 'Upload did not make bounded progress');
    }
    check(turns.length > 1, 'Stress asset did not span host turns');
    check(renderer.has_render_asset(kind, id), 'Complete asset not published');
    // Replacing an immutable resident resource is atomic, including cancellation.
    begin();
    renderer.advance_upload(256 * 1024);
    renderer.cancel_upload();
    check(renderer.has_render_asset(kind, id), 'Cancellation removed prior resource');
    begin();
    const unbudgetedStart = performance.now();
    while (!JSON.parse(renderer.advance_upload(2 * 1024 * 1024)).metadata) {
      // Same prepared data and device path, deliberately drained in one turn.
    }
    const unbudgetedMs = performance.now() - unbudgetedStart;
    const synchronousStart = performance.now();
    const synchronous = JSON.parse(
      kind === 'texture' ? renderer.import_texture(id, bytes) : renderer.import_glb(id, bytes),
    );
    const synchronousMs = performance.now() - synchronousStart;
    check(
      JSON.stringify(metadata) === JSON.stringify(synchronous),
      'Staged and synchronous metadata differ',
    );
    reports.push({
      kind,
      turns: turns.length,
      total_bytes: turns.reduce((a, b) => a + b, 0),
      max_bytes_per_turn: Math.max(...turns),
      max_transfer_ms: Math.max(...durations),
      synchronous_decode_and_upload_ms: synchronousMs,
      unbudgeted_transfer_ms: unbudgetedMs,
      cancelled_partial: true,
      prior_preserved: true,
    });
  }
  check(simulation.checkpoint_json() === checkpoint, 'Device transfers changed simulation');
  const scene = {
    schema_version: 1,
    id: 'be000000-0000-4000-8000-000000000099',
    label: 'Transfer probe',
    entities: Object.fromEntries(
      inputs.map(({ kind, id }, index) => [
        `be000000-0000-4000-8000-00000000009${index}`,
        {
          label: kind,
          parent: null,
          components: {
            'engine.transform3d@1': {
              translation: [index * 3 - 1.5, 0, 0],
              rotation: [0, 0, 0, 1],
              scale: [1, 1, 1],
            },
            [kind === 'texture' ? 'engine.sprite@1' : 'engine.mesh@1']:
              kind === 'texture' ? { texture: id, size: [2, 2] } : { asset: id },
          },
        },
      ]),
    ),
  };
  const probe = new WasmSimulation(JSON.stringify(scene), 1);
  const renderHash = async () => {
    renderer.frame_scene(probe);
    renderer.draw(probe);
    await new Promise(requestAnimationFrame);
    renderer.draw(probe);
    const screen = document.querySelector('canvas');
    const pixels = screen.toDataURL();
    const blank = document.createElement('canvas');
    blank.width = screen.width;
    blank.height = screen.height;
    check(pixels !== blank.toDataURL(), 'Pixel comparison captured an empty canvas');
    return hash(new TextEncoder().encode(pixels));
  };
  try {
    const synchronousPixels = await renderHash();
    // Each stress asset must actually contribute pixels. A nonempty clear/grid
    // image alone is insufficient evidence for transfer correctness.
    for (const [id, entity] of Object.entries(scene.entities)) {
      const reduced = structuredClone(scene);
      delete reduced.entities[id];
      const counterfactual = new WasmSimulation(JSON.stringify(reduced), 1);
      try {
        renderer.draw(counterfactual);
        await new Promise(requestAnimationFrame);
        renderer.draw(counterfactual);
        const without = await hash(
          new TextEncoder().encode(document.querySelector('canvas').toDataURL()),
        );
        check(without !== synchronousPixels, `${entity.label} did not contribute rendered pixels`);
      } finally {
        counterfactual.free();
      }
    }
    for (const { kind, id, bytes } of inputs) {
      if (kind === 'texture') renderer.begin_texture_upload(id, bytes);
      else renderer.begin_mesh_upload(id, bytes);
      while (!JSON.parse(renderer.advance_upload(256 * 1024)).metadata)
        await new Promise(requestAnimationFrame);
    }
    const stagedPixels = await renderHash();
    check(synchronousPixels === stagedPixels, 'Staged uploads changed rendered pixels');
    return { assets: reports, pixel_sha256: stagedPixels, pixel_equality: true };
  } finally {
    probe.free();
    renderer.frame_scene(simulation);
    renderer.draw(simulation);
  }
}
