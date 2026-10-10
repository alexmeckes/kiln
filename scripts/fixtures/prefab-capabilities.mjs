// Rust-authored fixtures and public Wasm/renderer APIs. No project writes or audio.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { GameHostUi } from '/game-host-ui.js';

const canvas = document.querySelector('#canvas');
const result = document.querySelector('#result');
const controls = document.querySelector('#controls');
const width = 800;
const height = 500;

function check(condition, message) {
  if (!condition) throw new Error(message);
}

async function hash(bytes) {
  const digest = await crypto.subtle.digest('SHA-256', bytes);
  return [...new Uint8Array(digest)].map((value) => value.toString(16).padStart(2, '0')).join('');
}

function identityMap(scene, instanceId) {
  return JSON.stringify(
    scene.entities[instanceId].components['engine.prefab_instance@1'].entity_map,
  );
}

try {
  await init();
  initialize();
  const response = await fetch('/prefab-composition-native.json', { cache: 'no-store' });
  check(response.ok, 'Generate target/prefab-composition-native.json before browser acceptance');
  const fixtureText = await response.text();
  const fixture = JSON.parse(fixtureText);
  check(fixture.ok, 'Native prefab fixture reported a failure');
  const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
  const renderer = await ArenaRenderer.create(canvas, backend);
  renderer.resize(width, height);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  const readback = document.createElement('canvas');
  readback.width = width;
  readback.height = height;
  const context = readback.getContext('2d', { willReadFrequently: true });
  const host = new GameHostUi(document.querySelector('#ui'), {
    pulse() {},
    unlock() {},
    onError(error) {
      throw error;
    },
  });

  async function draw(scene) {
    const source = JSON.stringify(scene);
    const simulation = WasmSimulation.editor(source, 73);
    try {
      const before = simulation.state_json();
      const authoredBefore = simulation.scene_json();
      const state = JSON.parse(before);
      await renderer.prepare_scene_render_pipeline(simulation);
      renderer.set_camera(
        JSON.stringify({
          projection: 'orthographic',
          target: [0, 0, 0],
          yaw: 0.3,
          pitch: 0.25,
          distance: 10,
          ortho_height: 7,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        }),
      );
      renderer.set_scene_camera(simulation);
      await new Promise((resolve) => requestAnimationFrame(resolve));
      renderer.draw(simulation);
      context.clearRect(0, 0, width, height);
      context.drawImage(canvas, 0, 0);
      const pixels = context.getImageData(0, 0, width, height).data;
      host.render(state.scene, simulation);
      check(simulation.state_json() === before, 'Rendering or UI changed authoritative state');
      check(simulation.scene_json() === authoredBefore, 'Rendering changed authored source');
      check(JSON.stringify(scene) === source, 'Browser altered the Rust-authored fixture');
      return { pixels: await hash(pixels), state, ui: host.state() };
    } finally {
      simulation.free();
    }
  }

  const evidence = [];
  for (const [name, fixtureCase] of Object.entries(fixture.result.cases)) {
    for (const texture of fixtureCase.textures ?? []) {
      const bytes = new Uint8Array(texture.bytes);
      check((await hash(bytes)) === texture.asset_id, `${name}: fixture texture hash mismatch`);
      renderer.import_texture(texture.asset_id, bytes);
    }
    const original = fixtureCase.scene;
    const candidate = fixtureCase.parameter_candidate_scene;
    check(candidate, `${name}: native fixture lacks the parameter counterfactual`);
    const instanceId = fixtureCase.instance.id;
    check(
      identityMap(original, instanceId) === identityMap(candidate, instanceId),
      `${name}: changing a typed argument changed generated identities`,
    );
    check(
      fixtureCase.resolved.dependencies.length === 3,
      `${name}: fixture must retain module, assembly and variant pins`,
    );
    const originalSource = JSON.stringify(original);
    const base = await draw(original);
    const changed = await draw(candidate);
    const repeated = await draw(original);
    check(
      base.pixels !== changed.pixels,
      `${name}: parameter change did not affect rendered pixels`,
    );
    check(base.pixels === repeated.pixels, `${name}: repeated detached render was not stable`);
    check(JSON.stringify(original) === originalSource, `${name}: preview changed the baseline`);
    check(
      identityMap(base.state.scene, instanceId) === identityMap(changed.state.scene, instanceId),
      `${name}: Wasm admission changed the generated identity map`,
    );
    const owners = Object.values(changed.state.scene.entities).filter(
      (entity) => entity.components['engine.prefab_instance@1'],
    );
    check(owners.length === 1, `${name}: nested slots gained independent ownership`);
    const metadata = owners[0].components['engine.prefab_composition@1'];
    check(metadata.dependencies.length === 3, `${name}: Wasm dropped source dependency pins`);
    check(metadata.overrides.length === 1, `${name}: Wasm dropped explicit instance overrides`);
    evidence.push({
      mode: name,
      parameter_changes_pixels: true,
      stable_generated_ids: true,
      single_ownership_group: true,
      dependency_pins_preserved: true,
      overrides_preserved: true,
      repeated_render_stable: true,
      observation_read_only: true,
      baseline_pixels: base.pixels,
      candidate_pixels: changed.pixels,
    });
    for (const [label, scene] of [
      ['Original', original],
      ['Parameter variant', candidate],
    ]) {
      const button = document.createElement('button');
      button.textContent = `${name.toUpperCase()} · ${label}`;
      button.onclick = async () => {
        try {
          await draw(scene);
        } catch (error) {
          result.textContent = JSON.stringify({ passed: false, error: String(error) }, null, 2);
        }
      };
      controls.append(button);
    }
  }
  result.textContent = JSON.stringify(
    {
      passed: true,
      backend,
      checks: evidence,
      fixture_sha256: await hash(new TextEncoder().encode(fixtureText)),
      fixture_source: 'target/prefab-composition-native.json',
      audio_device_created: false,
    },
    null,
    2,
  );
} catch (error) {
  result.textContent = JSON.stringify(
    { passed: false, error: String(error), stack: error?.stack },
    null,
    2,
  );
}
