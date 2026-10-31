import { GameHost } from '/game-host.js';
// Same scenes as the native offscreen proof. Device pixels are compared within
// each backend; native/Wasm simulation parity is verified by the CPU fixtures.
import init, {
  initialize,
  default_scene_json,
  WasmSimulation,
  ArenaRenderer,
} from '/pkg/engine_web.js';
const check = (ok, message) => {
  if (!ok) throw new Error(message);
};
const stable = (value) =>
  JSON.stringify(value, function (key, v) {
    return v && !Array.isArray(v) && typeof v === 'object'
      ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => a.localeCompare(b)))
      : v;
  });
// Keep exact comparisons and expose the first differing field for repair.
const checkSame = (actual, expected, message) => {
  const difference = (a, b, path) => {
    if (stable(a) === stable(b)) return null;
    if (a && b && typeof a === 'object' && typeof b === 'object') {
      for (const key of new Set([...Object.keys(a), ...Object.keys(b)])) {
        const result = difference(a[key], b[key], `${path}/${key}`);
        if (result) return result;
      }
    }
    return { path, actual: a, expected: b };
  };
  const result = difference(actual, expected, '');
  check(!result, `${message}: ${JSON.stringify(result)}`);
};
const hash = async (bytes) =>
  [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('');
try {
  await init();
  initialize();
  const catalogSimulation = WasmSimulation.editor(default_scene_json(), 17);
  try {
    window.fixtureCatalog = JSON.parse(catalogSimulation.catalog_json());
  } finally {
    catalogSimulation.free();
  }
  const fixture = await (await fetch('/runtime-rendering-data.json')).json();
  const nativeLayouts = await (await fetch('/runtime-ui-layouts.json')).json();
  const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
  const canvas = document.querySelector('#canvas');
  const renderer = await ArenaRenderer.create(canvas, backend);
  renderer.resize(320, 240);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  renderer.set_camera(JSON.stringify(fixture.camera));
  // JSON whitespace differs across Rust/JS serializers; import the exact bytes
  // served with the native fixture, not a reconstructed hash-addressed document.
  const program = new Uint8Array(
    await (await fetch('/runtime-rendering-program.json')).arrayBuffer(),
  );
  check((await hash(program)) === fixture.program_id, 'Program content hash differs');
  await renderer.import_material_program(fixture.program_id, program);
  const dependencyProbe = WasmSimulation.editor(
    JSON.stringify(fixture.cases.find((v) => v.name === 'post_order_a').scene),
    17,
  );
  try {
    check(
      JSON.parse(renderer.missing_material_programs(dependencyProbe)).length === 2,
      'Post programs absent from loading discovery',
    );
    check(
      JSON.parse(renderer.render_asset_ids(dependencyProbe)).programs.length === 2,
      'Post programs absent from lifetime ownership',
    );
  } finally {
    dependencyProbe.free();
  }
  for (const program of fixture.post_programs) {
    const bytes = new TextEncoder().encode(program.source);
    check((await hash(bytes)) === program.id, 'Post program content hash differs');
    await renderer.import_material_program(program.id, bytes);
  }
  await renderer.import_material_program(
    fixture.effect_program.id,
    new TextEncoder().encode(fixture.effect_program.source),
  );
  const readback = document.createElement('canvas');
  readback.width = 320;
  readback.height = 240;
  const context = readback.getContext('2d', { willReadFrequently: true });
  async function capture(simulation) {
    return new Promise((resolve, reject) =>
      requestAnimationFrame(() => {
        try {
          renderer.draw(simulation);
          context.clearRect(0, 0, 320, 240);
          context.drawImage(canvas, 0, 0);
          resolve(context.getImageData(0, 0, 320, 240).data);
        } catch (error) {
          reject(error);
        }
      }),
    );
  }
  const texture = new Uint8Array(fixture.texture_bytes);
  check((await hash(texture)) === fixture.texture_id, 'GPU atlas hash differs');
  renderer.import_texture(fixture.texture_id, texture);
  let gpuAllocations;
  let postAllocations;
  const observations = [];
  const blendPixels = new Map();
  const softTrailAllocations = new Map();
  for (const item of fixture.cases) {
    window.fixtureCase = item.name;
    renderer.set_camera(JSON.stringify(item.camera || fixture.camera));
    const simulation = item.preview_owner
      ? WasmSimulation.sequence_preview(
          JSON.stringify(item.scene),
          item.preview_owner,
          item.preview_ticks,
          17,
        )
      : item.requires_compute || item.live_runtime
        ? new WasmSimulation(JSON.stringify(item.scene), 17)
        : WasmSimulation.editor(JSON.stringify(item.scene), 17);
    try {
      if (item.advance_ticks) simulation.step(item.advance_ticks, '{}');
      if (item.time) simulation.step(Math.round(item.time * 60), '{}');
      // Static editor previews intentionally have no ticking systems. Effects
      // under continuation tests need the live feature runtime (or sequence preview).
      const checkpoint = simulation.checkpoint_json();
      if (
        item.preview_owner ||
        item.name.startsWith('visibility_') ||
        item.name.startsWith('shape_') ||
        item.name.startsWith('alignment_') ||
        item.name.startsWith('tail_') ||
        item.name.startsWith('softtrail_') ||
        item.name.startsWith('effectmat_') ||
        item.name.startsWith('decal_work_') ||
        item.name.startsWith('staging_')
      ) {
        checkSame(
          JSON.parse(checkpoint).scene,
          nativeLayouts.find((v) => v.name === item.name).preview_scene,
          `${item.name}: native/Wasm initial components differ`,
        );
      }
      if (item.requires_compute && backend === 'webgl') {
        let rejected = false;
        try {
          await renderer.prepare_scene_render_pipeline(simulation);
        } catch (error) {
          rejected = /compute|GPU particle/i.test(String(error));
        }
        check(rejected, 'Unsupported compute particles must reject during admission');
        observations.push({ name: item.name, unsupported_rejected: true });
        continue;
      }
      await renderer.prepare_scene_render_pipeline(simulation);
      const layout = JSON.parse(
        simulation.ui_layout(JSON.stringify({ viewport: [320, 240], scroll: {} })),
      );
      check(
        stable(layout) === stable(nativeLayouts.find((v) => v.name === item.name).layout),
        `${item.name}: native/Wasm layout differs`,
      );
      renderer.set_ui_views(simulation, JSON.stringify(layout), 1, 0, 0);
      const pixels = await capture(simulation);
      const visibility = JSON.parse(renderer.capabilities_json());
      checkSame(
        visibility.environment_lighting,
        nativeLayouts.find((v) => v.name === item.name).environment_diagnostics,
        `${item.name}: native/Wasm environment diagnostics differ`,
      );
      let stagingWork = null;
      if (item.name.startsWith('staging_')) {
        const receipt = () => JSON.parse(renderer.capabilities_json()).cpu_staging;
        const particleReceipt = () => JSON.parse(renderer.capabilities_json()).cpu_particle_scratch;
        const particleCleared = () => {
          const value = particleReceipt();
          check(
            value.length === 0 && value.retained_bytes <= 2097152,
            'Borrowed particle scratch escaped its view or retention cap',
          );
        };
        const cleared = (value) => {
          checkSame(value.lengths, [0, 0, 0], 'Staging contents survived a draw');
          check(
            value.retained_bytes.every((n) => n <= 2097152),
            'Staging retention exceeded cap',
          );
        };
        for (let i = 0; i < 2; i++) await capture(simulation);
        const before = receipt();
        const particleBefore = particleReceipt();
        for (let i = 0; i < 8; i++) {
          checkSame(
            await hash(await capture(simulation)),
            await hash(pixels),
            'Warm staging pixels changed',
          );
          cleared(receipt());
          particleCleared();
        }
        const after = receipt();
        const particleAfter = particleReceipt();
        checkSame(
          particleAfter.growth_views,
          particleBefore.growth_views,
          'Warm particle scratch grew',
        );
        checkSame(particleAfter.trims, particleBefore.trims, 'Warm particle scratch trimmed');
        checkSame(
          particleAfter.last_billboards,
          nativeLayouts.find((v) => v.name === item.name).staging_work.particle_after
            .last_billboards,
          'Native/Wasm expanded billboard counts differ',
        );
        checkSame(after.growth_views, before.growth_views, 'Warm staging grew');
        checkSame(after.trims, before.trims, 'Warm staging trimmed');
        checkSame(
          after.last_view_lengths,
          nativeLayouts.find((v) => v.name === item.name).staging_work.after.last_view_lengths,
          'Native/Wasm staging populations differ',
        );
        stagingWork = {
          before,
          after,
          particle_before: particleBefore,
          particle_after: particleAfter,
          rejected_draw_recovered: false,
        };
        if (item.name === 'staging_mixed') {
          // Reject after all three upload arrays have been filled, then recover.
          const scene = structuredClone(item.scene);
          for (const entity of Object.values(scene.entities)) {
            const c = entity.components;
            if (c['engine.render_pipeline@1'])
              c['engine.render_pipeline@1'].transparency = 'weighted';
            if (c['engine.particle_emitter@1']) {
              c['engine.particle_emitter@1'].capacity = 128;
              c['engine.particle_emitter@1'].burst = 128;
            }
          }
          const invalid = new WasmSimulation(JSON.stringify(scene), 17);
          try {
            invalid.step(1, '{}');
            await renderer.prepare_scene_render_pipeline(invalid);
            let rejected = false;
            try {
              await capture(invalid);
            } catch (error) {
              rejected = String(error).includes('4096 transparent triangles');
            }
            check(rejected, 'Oversized weighted draw admitted');
            cleared(receipt());
            particleCleared();
            check(receipt().last_view_success === false, 'Rejected draw was not recorded');
          } finally {
            invalid.free();
          }
          await renderer.prepare_scene_render_pipeline(simulation);
          checkSame(
            await hash(await capture(simulation)),
            await hash(pixels),
            'Rejected staging draw changed subsequent pixels',
          );
          cleared(receipt());
          particleCleared();
          stagingWork.rejected_draw_recovered = true;
        }
      }
      if (item.name.startsWith('decal_work_')) {
        const expected = nativeLayouts.find((v) => v.name === item.name).decal_work.effects;
        checkSame(visibility.effects_expansion, expected, 'Native/Wasm decal work differs');
        check(
          visibility.effects_expansion.receiver_lookup_entity_visits === 576,
          'Decal receiver lookup repeated the entity scan',
        );
      }
      if (item.name === 'effectmat_quad_tinted') {
        for (const vertex of [false, true]) {
          const candidate = structuredClone(item.scene);
          const owner = Object.values(candidate.entities).find(
            (e) => e.components['engine.surface@1'],
          );
          const surface = owner.components['engine.surface@1'];
          if (vertex) {
            surface.program = fixture.program_id;
            surface.parameters = {};
          } else surface.parameters.not_declared = 1;
          const bad = WasmSimulation.editor(JSON.stringify(candidate), 17);
          try {
            let rejected = false;
            try {
              await renderer.prepare_scene_render_pipeline(bad);
            } catch {
              rejected = true;
            }
            check(rejected, 'Invalid effect material admitted');
          } finally {
            bad.free();
          }
          check(
            (await hash(await capture(simulation))) === (await hash(pixels)),
            'Rejected effect replaced pixels',
          );
        }
      }
      if (item.name.startsWith('softtrail_')) {
        const key = item.name.replace(/_(hard|soft)$/, '');
        if (key !== item.name) {
          const allocations = stable({
            targets: visibility.render_targets,
            trail_capacity: visibility.trails.vertex_capacity,
          });
          check(
            !softTrailAllocations.has(key) || softTrailAllocations.get(key) === allocations,
            'Fade style reallocated targets or ribbon vertices',
          );
          softTrailAllocations.set(key, allocations);
        }
      }
      if (item.expected_workgroups !== undefined) {
        const groups = visibility.gpu_particles.draws.reduce((sum, v) => sum + v.workgroups, 0);
        check(
          groups === item.expected_workgroups,
          `${item.name}: unexpected GPU workgroups ${groups}`,
        );
        check(
          stable(visibility.gpu_particles.draws) ===
            stable(nativeLayouts.find((v) => v.name === item.name).gpu_visibility),
          `${item.name}: native/browser visibility differs`,
        );
      }
      if (item.expected_secondary_workgroups !== undefined) {
        const groups = visibility.render_pipeline.views[0].gpu_particles.reduce(
          (sum, v) => sum + v.workgroups,
          0,
        );
        check(
          groups === item.expected_secondary_workgroups,
          'Secondary view reused primary culling',
        );
      }
      let materialReuse = null;
      if (item.name.startsWith('effectmat_') && item.name.endsWith('_animated')) {
        for (let i = 0; i < 8; i++) {
          simulation.step(1, '{}');
          await capture(simulation);
        }
        const after = JSON.parse(renderer.capabilities_json());
        for (const key of ['material_binding_creations', 'material_buffer_creations'])
          check(
            visibility.render_work[key] === after.render_work[key],
            `${item.name}: animated parameters allocated ${key}`,
          );
        const reused =
          after.render_work.material_binding_reuses -
          visibility.render_work.material_binding_reuses;
        check(reused > 0, 'Missing warmed material reuse');
        check(
          stable(visibility.render_targets) === stable(after.render_targets),
          'Animated parameters reallocated targets',
        );
        checkSame(
          JSON.parse(simulation.checkpoint_json()).scene,
          nativeLayouts.find((v) => v.name === item.name).material_reuse.continued_scene,
          'Native/Wasm visible animation continuation differs',
        );
        materialReuse = { ticks: 8, reused };
        simulation.restore_checkpoint(checkpoint);
        check(
          (await hash(await capture(simulation))) === (await hash(pixels)),
          'Recycled uniforms changed restored pixels',
        );
      }
      if (item.visibility_probe) {
        const resources = stable(visibility.gpu_particles.resources);
        const away = structuredClone(item.camera || fixture.camera);
        away.target = [1000, 0, 0];
        renderer.set_camera(JSON.stringify(away));
        for (let i = 0; i < 12; i++) {
          simulation.step(1, '{}');
          await capture(simulation);
        }
        renderer.set_camera(JSON.stringify(item.camera || fixture.camera));
        const returnedPixels = await capture(simulation);
        if (['softtrail_standalone_soft', 'softtrail_particle_soft'].includes(item.name))
          check(
            returnedPixels[(120 * 320 + 160) * 4] > pixels[(120 * 320 + 160) * 4] + 20,
            'Moving opaque intersection did not change ribbon fade',
          );
        const returned = await hash(returnedPixels);
        const continued = simulation.checkpoint_json();
        check(
          stable(JSON.parse(continued).scene) ===
            stable(nativeLayouts.find((v) => v.name === item.name).visibility_continued),
          'Native/Wasm offscreen continuation components differ',
        );
        simulation.restore_checkpoint(checkpoint);
        simulation.step(12, '{}');
        check(
          simulation.checkpoint_json() === continued,
          'Offscreen stepping changed continuation',
        );
        check(
          (await hash(await capture(simulation))) === returned,
          'Camera re-entry changed restored pixels',
        );
        check(
          resources === stable(JSON.parse(renderer.capabilities_json()).gpu_particles.resources),
          'Culling allocated GPU buffers',
        );
        if (item.name.startsWith('effectmat_')) {
          const after = JSON.parse(renderer.capabilities_json());
          for (const [group, key] of [
            ['particles', 'billboard_instance_capacity'],
            ['particles', 'shared_xy_instance_capacity'],
            ['trails', 'vertex_capacity'],
          ])
            check(
              visibility[group][key] === after[group][key],
              `Effect material reallocated ${key}`,
            );
          check(
            stable(visibility.render_targets) === stable(after.render_targets),
            'Effect material reallocated targets',
          );
        }
        simulation.restore_checkpoint(checkpoint);
      }

      if (item.name.startsWith('blend_')) blendPixels.set(item.name, pixels.slice());
      if (item.name.startsWith('gpu_') && !['gpu_start', 'gpu_shift'].includes(item.name)) {
        const receipt = JSON.parse(renderer.capabilities_json()).gpu_particles.resources;
        check(
          gpuAllocations === undefined || receipt.allocated_owner_buffers === gpuAllocations,
          'GPU style edits allocated owner buffers',
        );
        gpuAllocations = receipt.allocated_owner_buffers;
        for (let i = 0; i < 12; i++) {
          simulation.step(1, '{}');
          await capture(simulation);
        }
        const beforePhases = Object.values(JSON.parse(checkpoint).scene.entities).map(
          (e) => e.components['engine.gpu_particle_state@1'],
        );
        const afterPhases = Object.values(
          JSON.parse(simulation.checkpoint_json()).scene.entities,
        ).map((e) => e.components['engine.gpu_particle_state@1']);
        check(
          stable(beforePhases) !== stable(afterPhases),
          'GPU phase check did not execute particle systems',
        );
        simulation.restore_checkpoint(checkpoint);
        check(
          (await hash(await capture(simulation))) === (await hash(pixels)),
          'GPU phase restore changed pixels',
        );
        check(
          stable(JSON.parse(renderer.capabilities_json()).gpu_particles.resources) ===
            stable(receipt),
          'GPU steady-state buffers changed',
        );
      }
      if (item.name.startsWith('depth_') || item.name.startsWith('blend_')) {
        const caps = JSON.parse(renderer.capabilities_json());
        for (let i = 0; i < 6; i++) await capture(simulation);
        const after = JSON.parse(renderer.capabilities_json());
        check(
          stable(caps.gpu_particles.resources) === stable(after.gpu_particles.resources),
          'Depth/blend draws allocated particle buffers',
        );
        check(
          stable(caps.render_targets) === stable(after.render_targets),
          'Depth/blend draws allocated view targets',
        );
      }
      if (item.name === 'sequence_gpu_burst') {
        const effect = 'f8100000-0000-4000-8000-000000000002';
        const ambient = 'f8100000-0000-4000-8000-000000000005';
        const mixer = 'f8100000-0000-4000-8000-000000000003';
        simulation.step(11, '{}');
        const continued = simulation.checkpoint_json();
        const finishedPixels = await hash(await capture(simulation));
        const scene = JSON.parse(continued).scene;
        check(
          scene.entities[effect].components['engine.gpu_particle_state@1'].stream.batches.length ===
            0,
          'Sequence stop retained GPU particles',
        );
        check(
          scene.entities[ambient].components['engine.gpu_particle_state@1'].phase_tick === 0,
          'Preview advanced ambient GPU phase',
        );
        check(
          scene.entities[mixer].components['engine.audio_mixer_state@1'].request_counter === 1,
          'Cue audio intent duplicated',
        );
        simulation.restore_checkpoint(checkpoint);
        simulation.step(11, '{}');
        check(simulation.checkpoint_json() === continued, 'Sequence GPU continuation differs');
        check(
          (await hash(await capture(simulation))) === finishedPixels,
          'Sequence GPU continuation pixels differ',
        );
        simulation.restore_checkpoint(checkpoint);
      }
      if (item.name === 'finite_world_before') {
        const before = stable(JSON.parse(renderer.capabilities_json()).gpu_particles.resources);
        for (let i = 0; i < 20; i++) {
          simulation.step(1, '{}');
          await capture(simulation);
        }
        check(
          stable(JSON.parse(renderer.capabilities_json()).gpu_particles.resources) === before,
          'Finite births/retirement allocated buffers',
        );
        simulation.restore_checkpoint(checkpoint);
        check(
          (await hash(await capture(simulation))) === (await hash(pixels)),
          'Finite restore resampled births',
        );
      }
      if (item.name.startsWith('post_') && item.name !== 'post_secondary') {
        const allocations = stable(JSON.parse(renderer.capabilities_json()).render_targets);
        check(
          postAllocations === undefined || allocations === postAllocations,
          'Live post edits allocated targets',
        );
        postAllocations = allocations;
      }
      if (item.name === 'post_order_a') {
        for (const program of [fixture.program_id, 'f'.repeat(64)]) {
          const invalid = structuredClone(item.scene);
          invalid.entities['e5000000-0000-4000-8000-000000000001'].components[
            'engine.render_pipeline@1'
          ].post.effects[0].program = program;
          const candidate = WasmSimulation.editor(JSON.stringify(invalid), 17);
          let rejected = false;
          try {
            await renderer.prepare_scene_render_pipeline(candidate);
          } catch {
            rejected = true;
          } finally {
            candidate.free();
          }
          check(rejected, 'Invalid post binding admitted');
          check(
            (await hash(await capture(simulation))) === (await hash(pixels)),
            'Rejected post changed live output',
          );
        }
        const invalid = new TextEncoder().encode(
          JSON.stringify({
            format: 'engine-material-program',
            version: 1,
            domain: 'post',
            source: 'fn post_effect(input: PostInput) -> f32 { return 1.; }',
          }),
        );
        let rejected = false;
        try {
          await renderer.import_material_program(await hash(invalid), invalid);
        } catch {
          rejected = true;
        }
        check(rejected, 'Invalid post shader admitted');
      }
      check(simulation.checkpoint_json() === checkpoint, `${item.name}: draw mutated checkpoint`);
      simulation.restore_checkpoint(checkpoint);
      const restored = await capture(simulation);
      check(
        (await hash(pixels)) === (await hash(restored)),
        `${item.name}: restored pixels differ`,
      );
      const pixel = (x, y) => [...pixels.slice((y * 320 + x) * 4, (y * 320 + x) * 4 + 4)];
      if (['gpu_texture', 'gpu_frame_clamp'].includes(item.name))
        check(
          pixel(160, 120)[0] > pixel(160, 120)[2] && pixel(160, 120)[1] > pixel(160, 120)[2],
          'GPU atlas missed yellow cell',
        );
      if (item.name === 'gpu_flipbook')
        check(pixel(160, 120)[1] > pixel(160, 120)[0], 'GPU atlas did not wrap to green cell');
      if (item.name === 'post_depth')
        check(pixel(160, 120)[1] > pixel(160, 120)[0] + 40, 'Depth effect missed opaque center');
      observations.push({
        samples: { center: pixel(160, 120), corner: pixel(5, 5) },
        name: item.name,
        pixel_sha256: await hash(pixels),
        exact_restore_pixels: true,
        material_reuse: materialReuse,
        environment_diagnostics: visibility.environment_lighting,
        staging_work: stagingWork,
        decal_work: item.name.startsWith('decal_work_') ? visibility.effects_expansion : null,
      });
    } finally {
      simulation.free();
    }
  }
  const decalPixels = (mode) =>
    observations.find((v) => v.name === `decal_work_${mode}`).pixel_sha256;
  for (const mode of ['clipped', 'shifted', 'rotated'])
    check(decalPixels(mode) !== decalPixels('hidden'), 'Decal proof rendered no marks');
  check(
    decalPixels('clipped') !== decalPixels('shifted'),
    'Moving projector did not change pixels',
  );
  check(
    decalPixels('clipped') !== decalPixels('rotated'),
    'Rotating projector did not change pixels',
  );
  for (const [a, b] of [
    [0, 1],
    [2, 3],
    [4, 5],
    [0, 8],
    [9, 10],
    [11, 12],
    [11, 13],
    [14, 15],
    [15, 16],
  ])
    check(
      observations[a].pixel_sha256 !== observations[b].pixel_sha256,
      `Expected visual difference ${a}/${b}`,
    );
  if (backend !== 'webgl')
    check(
      observations[6].pixel_sha256 !== observations[7].pixel_sha256,
      'GPU particle phase did not change pixels',
    );
  if (backend !== 'webgl') {
    check(
      observations[19].pixel_sha256 !== observations[24].pixel_sha256,
      'GPU clamped and looping frames were identical',
    );
    for (let i = 19; i < 24; i++)
      check(
        observations[18].pixel_sha256 !== observations[i].pixel_sha256,
        `GPU atlas/curve ${i} had no visual effect`,
      );
  }
  check(
    stable(observations[11].samples.corner) === stable(observations[13].samples.corner),
    'Depth effect tinted background',
  );
  for (const kind of ['standalone', 'particle']) {
    const item = (name) => observations.find((v) => v.name === `softtrail_${kind}_${name}`);
    for (const [hard, soft] of [
      ['hard', 'soft'],
      ['perspective_hard', 'perspective_soft'],
      ['weighted_hard', 'weighted_soft'],
      ['additive_hard', 'additive_soft'],
      ['secondary_hard', 'secondary_soft'],
      ['padded_hard', 'padded_soft'],
    ])
      check(
        item(hard).samples.center[0] > item(soft).samples.center[0] + 20,
        `${kind}: ribbon did not fade in ${soft}`,
      );
    check(
      item('empty_hard').pixel_sha256 === item('empty_soft').pixel_sha256,
      'Ribbon faded without opaque geometry',
    );
    check(
      item('far').samples.center[0] > item('soft').samples.center[0] + 20,
      'Ribbon did not recover away from wall',
    );
  }
  for (const kind of ['quad', 'standalone', 'attached']) {
    const item = (mode) => observations.find((v) => v.name === `effectmat_${kind}_${mode}`);
    for (const [a, b] of [
      ['default', 'tinted'],
      ['tinted', 'cut'],
      ['soft_hard', 'soft_soft'],
      ['clockoff', 'clockon'],
    ])
      check(
        item(a).pixel_sha256 !== item(b).pixel_sha256,
        `${kind}: material counterfactual ${a}/${b} unchanged`,
      );
    check(
      item('tinted').pixel_sha256 === item('resurrect').pixel_sha256,
      `${kind}: shader did not restore zero source alpha`,
    );
    check(
      item('soft_hard').samples.center[2] > item('soft_soft').samples.center[2] + 20,
      'Material bypassed soft fade',
    );
  }
  const tailPixels = (name) => observations.find((v) => v.name === `tail_${name}`).pixel_sha256;
  for (const [a, b] of [
    ['none', 'curve'],
    ['curve', 'textured'],
    ['curve', 'straight'],
    ['curve', 'camera'],
    ['detached', 'cut'],
    ['detached', 'expired'],
  ])
    check(tailPixels(a) !== tailPixels(b), `Missing particle trail visual difference ${a}/${b}`);
  for (const [a, b] of [
    ['none', 'break'],
    ['cut', 'expired'],
  ])
    check(tailPixels(a) === tailPixels(b), `Particle trail leaked geometry ${a}/${b}`);
  for (const kind of backend === 'webgpu' ? ['cpu', 'gpu'] : ['cpu']) {
    const pixels = (name) =>
      observations.find((v) => v.name === `alignment_${kind}_${name}`).pixel_sha256;
    for (const [a, b] of [
      ['plain', 'aspect'],
      ['aspect', 'aligned'],
      ['aligned', 'capped'],
      ['aligned', 'camera'],
    ])
      check(pixels(a) !== pixels(b), `Missing billboard geometry difference: ${kind} ${a}/${b}`);
    for (const [a, b] of [
      ['stationary', 'stationary_fixed'],
      ['parallel', 'parallel_fixed'],
    ])
      check(pixels(a) === pixels(b), `Unstable billboard fallback: ${kind} ${a}/${b}`);
  }
  if (backend !== 'webgl') {
    const pixels = (name) => observations.find((v) => v.name === name).pixel_sha256;
    check(
      pixels('sequence_gpu_empty') !== pixels('sequence_gpu_burst'),
      'Sequence GPU burst invisible',
    );
    check(
      pixels('sequence_gpu_empty') === pixels('sequence_gpu_drained'),
      'Sequence GPU stop retained pixels',
    );
    check(
      pixels('visibility_none') !== pixels('visibility_secondary'),
      'Secondary view did not render its visible effects',
    );
    check(
      pixels('visibility_none') !== pixels('visibility_curve_edge'),
      'Peak-size edge effect was culled',
    );
    check(
      pixels('finite_world_before') === pixels('visibility_world_detached'),
      'Offscreen owner hid world-space births',
    );
    for (const [a, b] of [
      ['shape_disk', 'shape_ring'],
      ['shape_sphere', 'shape_shell'],
      ['shape_line', 'shape_full_cone'],
      ['shape_local_before', 'shape_local_moved'],
    ]) {
      check(pixels(a) !== pixels(b), `Shaped pixels unchanged: ${a}/${b}`);
    }
    check(
      pixels('shape_world_before') === pixels('shape_world_moved'),
      'Shaped world births followed owner',
    );
    const red = (name) => observations.find((v) => v.name === name).samples.center[0];
    check(red('depth_soft_near') + 10 < red('depth_hard_near'), 'Soft intersection failed');
    check(red('depth_soft_far') > red('depth_soft_near') + 10, 'Moving wall did not release fade');
    check(
      red('depth_perspective_soft') + 10 < red('depth_perspective_hard'),
      'Perspective depth failed',
    );
    check(
      pixels('depth_secondary_hard') !== pixels('depth_secondary_soft'),
      'Secondary depth failed',
    );
    check(
      pixels('blend_sorted_ab') !== pixels('blend_sorted_ba'),
      'Sorted negative control failed',
    );
    const close = (a, b) =>
      blendPixels.get(a).every((v, i) => Math.abs(v - blendPixels.get(b)[i]) <= 2);
    check(close('blend_weighted_ab', 'blend_weighted_ba'), 'Weighted order differs');
    check(close('blend_additive_ab', 'blend_additive_ba'), 'Additive order differs');
    check(pixels('blend_weighted_ab') !== pixels('blend_additive_ab'), 'Additive was accumulated');
    check(
      pixels('finite_world_before') === pixels('finite_world_moved'),
      'World births followed their owner',
    );
    check(
      pixels('finite_local_before') !== pixels('finite_local_moved'),
      'Local births did not follow their owner',
    );
    check(pixels('finite_drained') === pixels('finite_stopped'), 'Drain/stop retained particles');
    check(
      pixels('finite_world_moved') !== pixels('finite_restarted'),
      'Restart did not use current birth frame',
    );
  }
  const postCase = fixture.cases.find((v) => v.name === 'post_order_a');
  const postSimulation = WasmSimulation.editor(JSON.stringify(postCase.scene), 17);
  try {
    renderer.clear_ui_views();
    await renderer.prepare_scene_render_pipeline(postSimulation);
    const baseline = await hash(await capture(postSimulation));
    renderer.resize(400, 300);
    await renderer.prepare_scene_render_pipeline(postSimulation);
    await capture(postSimulation);
    renderer.resize(320, 240);
    await renderer.prepare_scene_render_pipeline(postSimulation);
    check(
      (await hash(await capture(postSimulation))) === baseline,
      'Post resize roundtrip changed pixels',
    );
  } finally {
    postSimulation.free();
  }
  // Keep one existing fixture alive for physical browser pointer and DOM paint checks.
  const uiCase = fixture.cases.find((v) => v.name === 'ui_view_red');
  const simulation = new WasmSimulation(JSON.stringify(uiCase.scene), 17);
  await renderer.prepare_scene_render_pipeline(simulation);
  const host = new GameHost(canvas, document.querySelector('#game-ui'), {
    onError: (e) => {
      throw e;
    },
    presentUiViews: (sim, report, scale, x, y) =>
      sim
        ? renderer.set_ui_views(sim, JSON.stringify(report), scale, x, y)
        : renderer.clear_ui_views(),
  });
  host.audioEnabled = false;
  host.ui.unlock = () => {};
  host.configure(uiCase.scene);
  function draw() {
    host.update(JSON.parse(simulation.game_host_state_json()), {
      simulation,
      running: true,
      playing: true,
    });
    renderer.draw(simulation);
  }
  renderer.set_camera(JSON.stringify(fixture.camera));
  const owner = 'e5100000-0000-4000-8000-000000000003',
    button = 'e5100000-0000-4000-8000-000000000004';
  let saved;
  window.surfaceLab = {
    draw,
    value: () => host.ui.report.elements[button].widget.value.value,
    commit() {
      simulation.action_step(1, JSON.stringify(host.input(simulation)));
      draw();
      return this.value();
    },
    save() {
      saved = simulation.checkpoint_json();
      return JSON.parse(saved);
    },
    load() {
      host.reset();
      simulation.restore_checkpoint(saved);
      draw();
      return JSON.parse(simulation.checkpoint_json());
    },
    pick(x, y) {
      return JSON.parse(renderer.pick_ui_view(simulation, owner, x, y));
    },
    async resize() {
      const stage = document.querySelector('#stage');
      stage.style.width = '640px';
      stage.style.height = '480px';
      renderer.resize(640, 480);
      await renderer.prepare_scene_render_pipeline(simulation);
      draw();
    },
    async replace() {
      // Destroy an owner before allocating another runtime of the same scene.
      // An allocator may reuse its address; geometry must still be rejected.
      const source = JSON.stringify(fixture.cases[9].scene);
      const donor = WasmSimulation.editor(source, 17);
      renderer.set_ui_views(donor, JSON.stringify(host.ui.report), 1, 0, 0);
      donor.free();
      const candidate = WasmSimulation.editor(source, 17);
      await renderer.prepare_scene_render_pipeline(candidate);
      renderer.draw(candidate);
      let rejected = false;
      try {
        renderer.pick_ui_view(candidate, owner, 84, 84);
      } catch {
        rejected = true;
      }
      candidate.free();
      draw();
      return rejected;
    },
  };
  draw();
  window.fixtureReport = {
    passed: true,
    post_live_edits_reuse_targets: true,
    post_resize_roundtrip: true,
    post_rejected_candidates_preserved_pixels: true,
    backend,
    cases: observations,
    capabilities: JSON.parse(renderer.capabilities_json()),
  };
  document.querySelector('#report').textContent = JSON.stringify(window.fixtureReport, null, 2);
} catch (error) {
  window.fixtureReport = {
    passed: false,
    case: window.fixtureCase,
    error: String(error),
    stack: error?.stack,
  };
  document.querySelector('#report').textContent = JSON.stringify(window.fixtureReport, null, 2);
}
