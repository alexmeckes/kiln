// Replays the native pixel-presentation fixture through the real Wasm renderer. Node
// (scripts/browser/check-pixel-presentation-browser.mjs) owns screenshots and the viewport;
// this page owns the renderer, the simulation and the assertions, so pixel data never
// crosses the process boundary. Cases live in /pixel-presentation/cases/.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { cases } from '/pixel-presentation/cases/index.mjs';
import { assertion } from '/pixel-presentation/helpers.mjs';

const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';

async function decode(base64) {
  const image = new Image();
  image.src = 'data:image/png;base64,' + base64;
  await image.decode();
  const canvas = document.createElement('canvas');
  canvas.width = image.width;
  canvas.height = image.height;
  const context = canvas.getContext('2d', { willReadFrequently: true });
  context.drawImage(image, 0, 0);
  return {
    width: image.width,
    height: image.height,
    data: context.getImageData(0, 0, image.width, image.height).data,
  };
}
// How far the browser's bytes are from native's. Reported, never tolerated: the
// assertions are exact, and a colour-management difference is evidence to read.
function compare(browser, native) {
  if (browser.width !== native.width || browser.height !== native.height)
    return { identical: false, size_mismatch: [native.width, native.height] };
  let maxDelta = 0;
  let differing = 0;
  for (let at = 0; at < browser.data.length; at += 4) {
    const delta = Math.max(
      Math.abs(browser.data[at] - native.data[at]),
      Math.abs(browser.data[at + 1] - native.data[at + 1]),
      Math.abs(browser.data[at + 2] - native.data[at + 2]),
    );
    if (delta) differing++;
    if (delta > maxDelta) maxDelta = delta;
  }
  return { identical: differing === 0, max_channel_delta: maxDelta, differing_pixels: differing };
}

class Ctx {
  constructor(fixture, item, nativeCaptures) {
    this.fixture = fixture;
    this.item = item;
    this.nativeCaptures = nativeCaptures;
    this.surface = item.surface;
    this.scene = item.scene;
    this.data = item.data;
    this.captures = [];
  }
  async open() {
    this.canvas = document.createElement('canvas');
    this.canvas.id = 'case-canvas';
    document.body.append(this.canvas);
    await this.size(this.surface);
    this.renderer = await ArenaRenderer.create(this.canvas, backend);
    this.renderer.resize(...this.surface);
    this.renderer.set_grid(false);
    this.renderer.set_gizmos(false);
    this.renderer.set_camera(JSON.stringify(this.fixture.camera));
    this.simulation = WasmSimulation.editor(JSON.stringify(this.scene), 17);
  }
  close() {
    this.renderer?.free();
    this.simulation?.free();
    this.canvas?.remove();
  }
  // One canvas pixel per device pixel, so the screenshot is the frame.
  async size([width, height]) {
    this.canvas.width = width;
    this.canvas.height = height;
    this.canvas.style.width = `${width}px`;
    this.canvas.style.height = `${height}px`;
    await window.__viewport(width, height);
  }
  async setScene(label) {
    this.simulation.free();
    this.simulation = WasmSimulation.editor(JSON.stringify(this.data[`scene:${label}`]), 17);
  }
  setCamera(label) {
    this.renderer.set_camera(JSON.stringify(this.data[`camera:${label}`]));
  }
  async resize(surface) {
    await this.size(surface);
    this.renderer.resize(...surface);
    this.surface = surface;
  }
  // Admit the scene's render pipeline, draw it, and prove drawing left the complete
  // simulation state untouched.
  async prepareAndDraw() {
    const checkpoint = this.simulation.checkpoint_json();
    const state = this.simulation.state_json();
    await this.renderer.prepare_scene_render_pipeline(this.simulation);
    this.renderer.draw(this.simulation);
    await new Promise(requestAnimationFrame);
    if (this.simulation.checkpoint_json() !== checkpoint || this.simulation.state_json() !== state)
      throw new Error('Drawing mutated the simulation state');
  }
  // Read the frame back: Node screenshots the canvas element, this page decodes it.
  async capture(label = '') {
    const image = await decode(await window.__screenshot(this.item.name, label));
    const record = { label, size: [image.width, image.height] };
    const native = this.nativeCaptures.find((capture) => capture.label === label);
    if (native)
      record.native_comparison = compare(image, await decode(await window.__nativePng(native.png)));
    this.captures.push(record);
    return image;
  }
  capabilities() {
    return JSON.parse(this.renderer.capabilities_json());
  }
}

window.pixelLab = {
  ready: (async () => {
    await init();
    initialize();
    return { backend };
  })(),
  async runCase(fixture, item, nativeCaptures) {
    const ctx = new Ctx(fixture, item, nativeCaptures);
    let assertions;
    try {
      const run = cases[item.name];
      if (!run) throw new Error(`No browser case is registered for ${item.name}`);
      await ctx.open();
      assertions = await run(ctx);
    } catch (error) {
      assertions = [
        assertion(
          'case ran to completion',
          false,
          `${error}${error?.stack ? '\n' + error.stack : ''}`,
        ),
      ];
    } finally {
      ctx.close();
    }
    return {
      name: item.name,
      passed: assertions.every((a) => a.passed),
      assertions,
      captures: ctx.captures,
    };
  },
};
