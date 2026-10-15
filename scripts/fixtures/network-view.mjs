import init, { WasmNetworkView, ArenaRenderer } from './pkg/engine_web.js';
import { NetworkHost } from './network-host.js';
const report = document.querySelector('#report');
const button = document.querySelector('#run');
const ticket = (peer) => `fixture-only-${peer}-invitation-0000000000000000`;
const alice = 'e7800000-0000-4000-8000-000000000001';
const bob = 'e7800000-0000-4000-8000-000000000002';
const hidden = 'e7800000-0000-4000-8000-000000000003';
function require(value, message) {
  if (!value) throw new Error(message);
}
function privateFrame(frame, peer) {
  const text = JSON.stringify(frame);
  require(!text.includes('DO_NOT_SHIP') && !text.includes(hidden), 'Hidden server data escaped');
  require(!text.includes(
    peer === 'alice' ? 'BOB_INVENTORY' : 'ALICE_INVENTORY',
  ), 'Other inventory escaped');
  require(!('checkpoint' in frame) && !('source' in frame), 'Server authority escaped');
  require(frame.resources['fixture.scores@1'].peer['/credits'] ===
    (peer === 'alice' ? 12 : 99), 'Wrong peer resource');
}
await init();
button.onclick = async () => {
  button.disabled = true;
  report.textContent = 'Checking private replication and rendering…';
  const views = [],
    hosts = [],
    renderers = [];
  try {
    const bootstrap = (await (await fetch('/net/bootstrap')).json()).result;
    require(bootstrap.mode === 'view' &&
      !('source' in bootstrap) &&
      !('seed' in bootstrap), 'Private bootstrap exposed source');
    for (const peer of ['alice', 'bob']) {
      const view = new WasmNetworkView(bootstrap.session, JSON.stringify(bootstrap.identity));
      views.push(view);
      const host = new NetworkHost(view, { mode: 'view' });
      hosts.push(host);
      await host.connect(peer, ticket(peer), { lead: 5 });
      privateFrame(JSON.parse(view.network_authoritative_frame_json()), peer);
    }
    const initial = JSON.parse(views[0].network_authoritative_frame_json());
    require(!(bob in initial.entities), 'Distant peer inside interest');
    for (const action of ['poll', 'poll_update']) {
      const reply = await fetch('/net', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          action,
          peer: 'alice',
          ticket: ticket('alice'),
          generation: initial.generation,
        }),
      });
      require(!reply.ok, 'Full authority route accepted private peer');
    }
    let applied = 0;
    for (let i = 0; i < 18; i++) {
      await hosts[0].poll();
      const packet = hosts[0].predict({ move_x: 1 });
      const receipt = await hosts[0].send(packet);
      if (receipt.admission === 'queued') applied++;
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    await new Promise((resolve) => setTimeout(resolve, 120));
    const moved = (await hosts[0].poll()).frame;
    privateFrame(moved, 'alice');
    require(moved.entities[alice].presentation.translation[0] >
      initial.entities[alice].presentation.translation[0], 'Owned input did not move server');
    const before = views[0].network_authoritative_frame_json();
    const corrupt = structuredClone(moved);
    corrupt.tick++;
    let rejected = false;
    try {
      views[0].receive_network_update(JSON.stringify(corrupt));
    } catch {
      rejected = true;
    }
    require(rejected &&
      views[0].network_authoritative_frame_json() === before, 'Corrupt view changed client');
    const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
    for (let i = 0; i < 2; i++) {
      await hosts[i].poll();
      const view = views[i];
      const frame = JSON.parse(view.network_authoritative_frame_json());
      privateFrame(frame, i === 0 ? 'alice' : 'bob');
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
      const unchanged = view.network_authoritative_frame_json();
      await renderer.prepare_network_view(view);
      renderer.draw_network_view(view);
      require(renderer.frame_count() > 0, 'No renderer frame');
      const poses = JSON.parse(view.presentation_json());
      require(poses.length === (i === 0 ? 1 : 2), 'Wrong visible entity count');
      for (const pose of poses) {
        const point = JSON.parse(
          renderer.project_world_points(JSON.stringify([pose.translation])),
        )[0];
        require(point !== null, 'Probe outside camera');
        const picked = renderer.pick_network_view(view, point[0], point[1]);
        require(picked === pose.id ||
          picked?.id === pose.id, `Picking mismatch: ${JSON.stringify(picked)}`);
      }
      require(unchanged ===
        view.network_authoritative_frame_json(), 'Rendering changed authoritative view');
    }
    const oldGeneration = hosts[0].status().generation;
    await hosts[0].disconnect();
    await hosts[0].connect('alice', ticket('alice'));
    require(hosts[0].status().generation > oldGeneration, 'Reconnect did not retire generation');
    report.textContent = JSON.stringify(
      {
        passed: true,
        backend,
        sourceFreeBootstrap: true,
        privateClients: 2,
        fullCheckpointRoutesDenied: 2,
        ownedInputsQueued: applied,
        renderFrames: renderers.map((r) => r.frame_count()),
        visibleEntities: [1, 2],
        corruptFrameAtomic: true,
        generationRetired: true,
        scope:
          'Actual native HTTP to stock SDK WasmNetworkView; renderer/picking on selected backend. Interest entry/exit and native/Wasm exact continuation are separate fixture evidence.',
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
    for (const host of hosts) await host.disconnect().catch(() => {});
    for (const renderer of renderers) renderer.free();
    for (const view of views) view.free();
    button.disabled = false;
  }
};
