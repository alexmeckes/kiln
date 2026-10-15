import init, { WasmNetworkView, ArenaRenderer } from './pkg/engine_web.js';
import { NetworkHost } from './network-host.js';
import {
  loadNetworkViewAssets,
  updateNetworkViewMeshStreaming,
  networkViewMeshStatus,
} from './network-view-runtime.js';
await init();
const check = (v, m) => {
  if (!v) throw new Error(m);
};
const pause = () => new Promise((r) => setTimeout(r, 20));
const ticket = (p) => `fixture-only-${p}-invitation-0000000000000000`;
const meshId = 'e7800000-0000-4000-8000-000000000040';
const report = document.querySelector('#report');
document.querySelector('#run').onclick = async () => {
  const hosts = [],
    views = [];
  let renderer, release;
  const originalFetch = window.fetch;
  try {
    report.textContent = 'Checking network pages and authenticated detail…';
    const boot = (await (await fetch('/net/bootstrap')).json()).result;
    for (const peer of ['alice', 'bob']) {
      const view = new WasmNetworkView(boot.session, JSON.stringify(boot.identity));
      views.push(view);
      const host = new NetworkHost(view, { mode: 'view' });
      hosts.push(host);
      await host.connect(peer, ticket(peer), { lead: 5 });
    }
    const frame = JSON.parse(views[0].network_authoritative_frame_json());
    const mesh = frame.entities[meshId].presentation;
    const high = mesh.mesh_lod.levels[0].asset,
      low = mesh.mesh_id;
    check(
      frame.assets.length === 2 && frame.assets.includes(high) && frame.assets.includes(low),
      'Wrong public allowlist',
    );
    check(
      Object.values(frame.entities).some((e) => e.presentation?.terrain),
      'Generated terrain missing',
    );
    check(!JSON.stringify(frame).includes('DO_NOT_SHIP'), 'Private fields escaped');
    const denied = await fetch(`/assets/${high}`);
    check(!denied.ok, 'Anonymous asset request admitted');
    renderer = await ArenaRenderer.create(
      document.querySelector('canvas'),
      new URL(location.href).searchParams.get('backend') || 'webgpu',
    );
    renderer.resize(640, 480);
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    const camera = (distance) =>
      renderer.set_camera(
        JSON.stringify({
          projection: 'orthographic',
          target: [0, 1, 0],
          yaw: 0.4,
          pitch: 1.1,
          distance,
          ortho_height: 20,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        }),
      );
    camera(10);
    await loadNetworkViewAssets(renderer, views[0], hosts[0]);
    const draw = async () => {
      renderer.draw_network_view(views[0]);
      await new Promise(requestAnimationFrame);
      renderer.draw_network_view(views[0]);
      return JSON.parse(renderer.capabilities_json()).mesh_lod.draws.filter(
        (r) => r.entity === meshId || r.id === meshId,
      );
    };
    const draws = () => JSON.parse(renderer.capabilities_json()).mesh_lod.draws;
    await draw();
    check(
      draws().some((r) => r.asset === low),
      'Missing base mesh',
    );
    const gate = new Promise((r) => {
      release = r;
    });
    window.fetch = async (...args) => {
      if (String(args[0]).endsWith(`/assets/${high}`)) await gate;
      return originalFetch(...args);
    };
    updateNetworkViewMeshStreaming(renderer, views[0], hosts[0]);
    check(networkViewMeshStatus(renderer, views[0]).phase === 'loading', 'Detail not requested');
    // Required destination/base admission has a lane while optional detail waits.
    check((await hosts[0].loadViewAsset(low)).bytes.length > 0, 'Foreground asset blocked');
    await hosts[0].poll();
    await draw();
    check(
      draws().some((r) => r.asset === low),
      'Pending detail lost fallback',
    );
    release();
    for (let i = 0; i < 150 && networkViewMeshStatus(renderer, views[0]).phase === 'loading'; i++)
      await pause();
    check(
      networkViewMeshStatus(renderer, views[0]).phase === 'idle',
      JSON.stringify(networkViewMeshStatus(renderer, views[0])),
    );
    await draw();
    check(
      draws().some((r) => r.asset === high),
      'Authenticated detail not selected',
    );
    const before = views[0].network_authoritative_frame_json();
    const picks = [];
    for (const x of [0.3, 0.4, 0.5, 0.6, 0.7])
      for (const y of [0.3, 0.4, 0.5, 0.6, 0.7])
        picks.push(renderer.pick_network_view(views[0], x, y));
    check(picks.includes(meshId), 'Mesh pick identity missing');
    check(views[0].network_authoritative_frame_json() === before, 'Rendering changed view state');
    window.fetch = originalFetch;
    await hosts[0].poll();
    await hosts[0].send(hosts[0].predict({ travel: 1 }));
    let prepared;
    for (let i = 0; i < 100; i++) {
      prepared = (await hosts[0].poll()).frame;
      if (prepared.world.phase === 'prepared') break;
      await pause();
    }
    check(prepared.world.phase === 'prepared', 'No prepared travel');
    const epoch = prepared.world.epoch;
    for (let i = 0; i < 2; i++) {
      const candidate = await hosts[i].travelCandidate(epoch);
      check(
        Object.values(candidate.entities).some((e) => e.presentation?.terrain),
        'Destination pages not admitted',
      );
      const preview = new WasmNetworkView(boot.session, JSON.stringify(boot.identity));
      try {
        preview.connect_network_frame(JSON.stringify(candidate), 2);
        await loadNetworkViewAssets(renderer, preview, hosts[i]);
        renderer.draw_network_view(preview);
      } finally {
        preview.free();
      }
      await hosts[i].readyForTravel(epoch);
      if (i === 0) {
        const waiting = (await hosts[0].poll()).frame;
        check(
          waiting.world.phase === 'prepared' && waiting.tick === prepared.tick,
          'Peer barrier bypassed',
        );
      }
    }
    let active;
    for (let i = 0; i < 100; i++) {
      active = (await hosts[0].poll()).frame;
      if (active.world.phase === 'active') break;
      await pause();
    }
    check(active.world.active_scene !== prepared.world.active_scene, 'World did not activate');
    await loadNetworkViewAssets(renderer, views[0], hosts[0]);
    await draw();
    const read = document.createElement('canvas');
    read.width = 640;
    read.height = 480;
    const ctx = read.getContext('2d');
    ctx.drawImage(document.querySelector('canvas'), 0, 0);
    const pixels = ctx.getImageData(0, 0, 640, 480).data;
    let lit = 0;
    for (let i = 0; i < pixels.length; i += 4)
      if (pixels[i] + pixels[i + 1] + pixels[i + 2] > 70) lit++;
    check(lit > 1000, 'No visible pixels');
    report.textContent = JSON.stringify(
      {
        passed: true,
        backend: JSON.parse(renderer.capabilities_json()).backend,
        publicAssets: 2,
        anonymousDenied: true,
        backgroundPolling: true,
        baseFallback: true,
        detailAdmitted: true,
        stablePicking: true,
        terrainInBothWorlds: true,
        peerBarrier: true,
        litPixels: lit,
        scope:
          'Actual native HTTP authority, stock Wasm private views, authenticated mesh residency and generated terrain world admission; no game created.',
      },
      null,
      2,
    );
  } catch (error) {
    report.textContent = JSON.stringify(
      { passed: false, error: String(error.stack || error) },
      null,
      2,
    );
  } finally {
    release?.();
    window.fetch = originalFetch;
    for (const host of hosts) await host.disconnect().catch(() => {});
    renderer?.free();
    for (const view of views) view.free();
  }
};
