import init, { WasmNetworkView, ArenaRenderer } from './pkg/engine_web.js';
import { NetworkHost } from './network-host.js';
const button = document.querySelector('#run'),
  report = document.querySelector('#report');
const ticket = (peer) => `fixture-only-${peer}-invitation-0000000000000000`;
const root = 'e7800000-0000-4000-8000-000000000000',
  destination = 'e7800000-0000-4000-8000-000000000020',
  decor = 'e7800000-0000-4000-8000-000000000022';
function require(value, message) {
  if (!value) throw new Error(message);
}
const pause = () => new Promise((resolve) => setTimeout(resolve, 20));
await init();
button.onclick = async () => {
  button.disabled = true;
  report.textContent = 'Admitting two world transitions…';
  const clients = [],
    hosts = [],
    renderers = [];
  try {
    const boot = (await (await fetch('/net/bootstrap')).json()).result;
    const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
    for (const [i, peer] of ['alice', 'bob'].entries()) {
      const client = new WasmNetworkView(boot.session, JSON.stringify(boot.identity));
      clients.push(client);
      const host = new NetworkHost(client, { mode: 'view' });
      hosts.push(host);
      await host.connect(peer, ticket(peer), { lead: 5 });
      const canvas = document.querySelector(`#view${i}`);
      const renderer = await ArenaRenderer.create(canvas, backend);
      renderers.push(renderer);
      renderer.resize(canvas.width, canvas.height);
      renderer.set_grid(false);
      renderer.set_gizmos(false);
      renderer.set_camera(
        JSON.stringify({
          projection: 'orthographic',
          target: [5, 0, 0],
          yaw: 0,
          pitch: 0.2,
          distance: 20,
          ortho_height: 9,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        }),
      );
    }
    const generations = hosts.map((h) => h.status().generation);
    const transitions = [];
    for (const target of [destination, root]) {
      await hosts[0].poll();
      const stalePacket = hosts[0].predict({ travel: 1 });
      await hosts[0].send(stalePacket);
      let prepared;
      for (let retry = 0; retry < 80; retry++) {
        prepared = (await hosts[0].poll()).frame;
        if (prepared.world.phase === 'prepared') break;
        await pause();
      }
      require(prepared.world.phase === 'prepared' &&
        prepared.world.destination === target, 'World did not prepare requested destination');
      require(!JSON.stringify(prepared).includes('DO_NOT_SHIP'), 'Private source escaped');
      await hosts[1].poll();
      const epoch = prepared.world.epoch;
      for (let i = 0; i < 2; i++) {
        const candidate = await hosts[i].travelCandidate(epoch);
        require(decor in candidate.entities ===
          (target === destination), 'Wrong candidate projection');
        const preview = new WasmNetworkView(boot.session, JSON.stringify(boot.identity));
        try {
          preview.connect_network_frame(JSON.stringify(candidate), 2);
          await renderers[i].prepare_network_view(preview);
          renderers[i].draw_network_view(preview);
          const poses = JSON.parse(preview.presentation_json());
          for (const pose of poses) {
            const point = JSON.parse(
              renderers[i].project_world_points(JSON.stringify([pose.translation])),
            )[0];
            require(point !== null &&
              renderers[i].pick_network_view(preview, point[0], point[1]) ===
                pose.id, 'Prepared picking mismatch');
          }
        } finally {
          preview.free();
        }
        await hosts[i].readyForTravel(epoch);
        if (i === 0) {
          const waiting = (await hosts[0].poll()).frame;
          require(waiting.world.phase === 'prepared' &&
            waiting.tick === prepared.tick, 'Server bypassed second peer barrier');
        }
      }
      let active;
      for (let retry = 0; retry < 80; retry++) {
        active = (await hosts[0].poll()).frame;
        if (active.world.phase === 'active' && active.world.active_scene === target) break;
        await pause();
      }
      require(active.world.phase === 'active' &&
        active.world.active_scene === target, 'Ready travel did not activate');
      require(active.ownership_epoch > prepared.ownership_epoch &&
        active.tick >= prepared.tick, 'World authority epoch/clock did not advance');
      let rejected = false;
      try {
        await hosts[0].send(stalePacket);
      } catch {
        rejected = true;
      }
      require(rejected, 'Old-world input accepted');
      const before = clients[0].network_authoritative_frame_json();
      require(JSON.parse(clients[0].receive_network_update(JSON.stringify(prepared)))
        .ignored, 'Old-world frame accepted');
      require(before ===
        clients[0].network_authoritative_frame_json(), 'Stale world changed client');
      await hosts[1].poll();
      for (let i = 0; i < 2; i++) {
        require(hosts[i].status().generation === generations[i], 'Travel reconnected peer');
        await renderers[i].prepare_network_view(clients[i]);
        renderers[i].draw_network_view(clients[i]);
      }
      transitions.push({
        target,
        epoch,
        sequence: active.world.sequence,
        barrierTick: prepared.tick,
        activeTick: active.tick,
        retiredOwnership: prepared.ownership_epoch,
      });
    }
    report.textContent = JSON.stringify(
      {
        passed: true,
        backend,
        transitions,
        stableGenerations: generations,
        renderFrames: renderers.map((r) => r.frame_count()),
        privateViews: true,
        peerBarrier: true,
        stalePacketsRejected: true,
        scope:
          'Actual native HTTP + two public SDK Wasm clients, two-way prepared world rendering/picking and peer admission; exact native/Wasm campaign saves are separate evidence.',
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
    for (const h of hosts) await h.disconnect().catch(() => {});
    for (const r of renderers) r.free();
    for (const c of clients) c.free();
    button.disabled = false;
  }
};
