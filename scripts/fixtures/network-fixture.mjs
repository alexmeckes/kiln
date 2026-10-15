import init, { WasmSimulation } from './pkg/multiplayer_browser.js';
import { NetworkHost } from './network-host.js';
await init();
const report = document.querySelector('#report');
const button = document.querySelector('#run');
const canvas = document.querySelector('#view');
const ticket = (peer) => `fixture-only-${peer}-invitation-0000000000000000`;
const aliceEntity = 'e7800000-0000-4000-8000-000000000001';
const bobEntity = 'e7800000-0000-4000-8000-000000000002';
function require(value, message) {
  if (!value) throw new Error(message);
}
function draw(frame, poses = null) {
  const ctx = canvas.getContext('2d');
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  for (const [id, color, row] of [
    [aliceEntity, '#8fe5bc', 70],
    [bobEntity, '#f4b266', 150],
  ]) {
    const x =
      poses?.find((pose) => pose.id === id)?.translation[0] ??
      frame.checkpoint.scene.entities[id].components['engine.transform3d@1'].translation[0];
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.arc(380 + x * 120, row, 18, 0, Math.PI * 2);
    ctx.fill();
    ctx.font = '16px system-ui';
    ctx.fillText(`${id === aliceEntity ? 'Alice' : 'Bob'}: ${x.toFixed(4)} m`, 20, row);
  }
}
button.onclick = async () => {
  button.disabled = true;
  report.textContent = 'Connecting native server and two independent Wasm clients…';
  let a, b, ah, bh;
  try {
    const bootstrap = (await (await fetch('/net/bootstrap')).json()).result;
    a = new WasmSimulation(JSON.stringify(bootstrap.source), bootstrap.seed);
    b = new WasmSimulation(JSON.stringify(bootstrap.source), bootstrap.seed);
    ah = new NetworkHost(a);
    bh = new NetworkHost(b);
    await ah.connect('alice', ticket('alice'), { lead: 5 });
    await bh.connect('bob', ticket('bob'), { lead: 5 });
    let deniedLocal = false;
    try {
      a.action_step(1, '{}');
    } catch {
      deniedLocal = true;
    }
    require(deniedLocal, 'Connected client allowed local stepping');
    let delayed = [],
      duplicate = 0,
      dropped = 0,
      reordered = 0,
      corrected = 0,
      late = 0;
    const receipts = [];
    let deltaUpdates = 0;
    let fullUpdates = 0;
    let wireBytes = 0;
    let fullBytes = 0;
    let presentationSamples = 0;
    let delayedRemoteSamples = 0;
    for (let i = 0; i < 36; i++) {
      await ah.poll();
      await bh.poll();
      const ap = ah.predict({ move_x: 1 });
      const bp = bh.predict({ move_x: -0.5 });
      if (i % 8 === 0) dropped++;
      else if (i % 5 === 0) delayed.push(ap);
      else await ah.send(ap);
      await bh.send(bp);
      if (i % 6 === 0) {
        const result = await bh.send(bp);
        require(result.admission === 'duplicate', 'Duplicate not idempotent');
        duplicate++;
      }
      if (i % 5 === 3 && delayed.length) {
        const result = await ah.send(delayed.shift());
        reordered++;
        if (result.admission === 'late') late++;
      }
      const observed = await ah.poll();
      if (observed.update.kind === 'delta') deltaUpdates++;
      else fullUpdates++;
      wireBytes += JSON.stringify(observed.update).length;
      fullBytes += JSON.stringify(observed.frame).length;
      const beforeRender = a.checkpoint_json();
      ah.samplePresentation();
      const poses = JSON.parse(a.render_presentation_json(1));
      require(poses.entities.length > 0, 'Missing network presentation');
      const localX = poses.entities.find((pose) => pose.id === aliceEntity).translation[0];
      const remoteX = poses.entities.find((pose) => pose.id === bobEntity).translation[0];
      require(localX ===
        JSON.parse(beforeRender).scene.entities[aliceEntity].components['engine.transform3d@1']
          .translation[0], 'Remote buffer delayed local prediction');
      const authoritativeRemoteX =
        observed.frame.checkpoint.scene.entities[bobEntity].components['engine.transform3d@1']
          .translation[0];
      if (Math.abs(remoteX - authoritativeRemoteX) > 0.00001) delayedRemoteSamples++;

      require(beforeRender === a.checkpoint_json(), 'Network rendering changed simulation');
      require(JSON.parse(a.interpolation_status_json()).network_buffered_frames <=
        16, 'Unbounded network presentation history');
      presentationSamples++;

      if (observed.report.corrected) corrected++;
      if (i % 9 === 0)
        receipts.push({ report: observed.report, server_tick: observed.frame.checkpoint.tick });
      draw(observed.frame, poses.entities);
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    for (const packet of delayed) await ah.send(packet);
    const latePacket = ah.predict({ move_x: 1 });
    await new Promise((resolve) => setTimeout(resolve, 220));
    const lateResult = await ah.send(latePacket);
    require(lateResult.admission ===
      'late', 'Late input did not receive explicit rejection receipt');
    late++;
    // Deliberately lose the response delay beyond the future input horizon, then
    // request a fresh complete frame without predicting more local ticks.
    await new Promise((resolve) => setTimeout(resolve, 220));
    const af = await ah.poll();
    const bf = await bh.poll();
    require(JSON.parse(a.checkpoint_json()).checksum ===
      af.frame.checkpoint.checksum, 'Alice did not converge to its exact server frame');
    require(JSON.parse(b.checkpoint_json()).checksum ===
      bf.frame.checkpoint.checksum, 'Bob did not converge to its exact server frame');
    const ax =
      af.frame.checkpoint.scene.entities[aliceEntity].components['engine.transform3d@1']
        .translation[0];
    const bx =
      bf.frame.checkpoint.scene.entities[bobEntity].components['engine.transform3d@1']
        .translation[0];
    require(ax > 0 && bx < 0, 'Peer-owned movement was not independent');
    const oldPacket = ah.predict({ move_x: 1 });
    const oldGeneration = ah.status().generation;
    await ah.disconnect();
    await ah.connect('alice', ticket('alice'), { lead: 5 });
    require(ah.status().generation > oldGeneration, 'Reconnect did not retire old generation');
    const stale = await fetch('/net', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action: 'input', ticket: ticket('alice'), packet: oldPacket }),
    });
    require(stale.status === 400, 'Stale generation accepted');
    const wrong = { ...oldPacket, peer: 'bob', generation: bh.status().generation };
    const unauthorized = await fetch('/net', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action: 'input', ticket: ticket('alice'), packet: wrong }),
    });
    require(unauthorized.status === 400, 'Peer impersonation accepted');
    const mismatch = await fetch('/net', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        action: 'join',
        peer: 'alice',
        ticket: ticket('alice'),
        identity: { ...bootstrap.identity, source: 'wrong' },
      }),
    });
    require(mismatch.status === 400, 'Wrong simulation admitted');
    require(delayedRemoteSamples > 0, 'Remote presentation never used delayed authority');
    require(deltaUpdates > 0 &&
      wireBytes < fullBytes, 'Delta replication did not reduce fixture wire bytes');
    const final = await ah.poll();
    draw(final.frame);
    report.textContent = JSON.stringify(
      {
        passed: true,
        transport: 'native loopback HTTP + two production WasmSimulation clients',
        identity: bootstrap.identity,
        session: bootstrap.session,
        dropped,
        duplicate,
        reordered,
        late,
        corrected,
        exact_convergence: true,
        deltaUpdates,
        fullUpdates,
        wireBytes,
        fullBytes,
        presentationSamples,
        delayedRemoteSamples,
        rejected_local_step: deniedLocal,
        reconnect: true,
        stale_generation_rejected: true,
        impersonation_rejected: true,
        identity_mismatch_rejected: true,
        positions: { alice: ax, bob: bx },
        receipts,
        final_checksum: final.frame.checkpoint.checksum,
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
    for (const host of [ah, bh]) {
      if (host) await host.disconnect().catch(() => {});
    }
    a?.free();
    b?.free();
    button.disabled = false;
  }
};
