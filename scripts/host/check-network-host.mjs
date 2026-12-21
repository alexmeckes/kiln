import assert from 'node:assert/strict';
import { NetworkHost } from '../../web/network-host.js';
let applied = 0,
  disconnected = 0,
  sequence = 0;
const simulation = {
  network_identity_json: () => JSON.stringify({ protocol: 1 }),
  connect_network_frame: () => {
    applied++;
  },
  predict_network_actions: (actions) =>
    JSON.stringify({
      peer: 'alice',
      generation: 1,
      sequence: ++sequence,
      actions: JSON.parse(actions),
    }),
  network_authoritative_frame_json: () => JSON.stringify({ checkpoint: { tick: 1 } }),
  network_acknowledged_frame: () => 'f'.repeat(64),
  set_network_render_elapsed: (seconds) => {
    assert.ok(seconds >= 0 && seconds <= 0.25);
  },
  receive_network_update: () => {
    applied++;
    return JSON.stringify({ corrected: true });
  },
  disconnect_network: () => {
    disconnected++;
  },
};
const calls = [];
let deferred = null;
const fetchImpl = async (_url, options) => {
  const request = JSON.parse(options.body);
  calls.push(request);
  if (request.action === 'poll_update' && deferred) return deferred;
  return new Response(
    JSON.stringify({
      ok: true,
      result: request.action === 'join' ? { generation: 1 } : { admission: 'queued' },
    }),
    { status: 200, headers: { 'content-type': 'application/json' } },
  );
};
const host = new NetworkHost(simulation, { fetchImpl });
await host.connect('alice', 'a'.repeat(32));
const packet = host.predict({ move_x: 1 });
await host.send(packet);
await host.send(packet);
assert.deepEqual(calls[1], calls[2]);
assert.equal(host.status().connected, true);
host.samplePresentation(performance.now() + 1000);
assert.throws(() => host.samplePresentation(NaN), /finite/);
assert.equal(JSON.stringify(host.status()).includes('a'.repeat(32)), false);
let release;
deferred = new Promise((resolve) => {
  release = resolve;
});
const poll = host.poll();
await assert.rejects(host.poll(), /already in progress/);
await host.disconnect();
release(new Response(JSON.stringify({ ok: true, result: { generation: 1 } })));
await assert.rejects(poll, /superseded/);
assert.equal(applied, 1);
assert.equal(calls.find((r) => r.action === 'poll_update').acknowledged, 'f'.repeat(64));
assert.equal(disconnected, 1);
assert.equal(host.status().connected, false);
assert.throws(
  () => new NetworkHost(simulation, { endpoint: 'https://example.com/net' }),
  /current origin/,
);
const oversized = new NetworkHost(simulation, {
  fetchImpl: async () => new Response('{}', { headers: { 'content-length': '999999999' } }),
});
await assert.rejects(oversized.connect('alice', 'a'.repeat(32)), /exceeds/);
assert.equal(applied, 1);
console.log(
  JSON.stringify({
    passed: true,
    cases: [
      'exact retry packet',
      'exclusive requests',
      'no credentials in status',
      'disconnect rejects late reply',
      'same origin',
      'bounded response',
    ],
  }),
);

// Private views have no checkpoint acknowledgement and cannot fetch arbitrary
// project assets. Credentials stay in same-origin, no-redirect request headers.
const assetId = '039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81';
const viewCalls = [];
let assetResponse = () =>
  new Response(new Uint8Array([1, 2, 3]), {
    headers: { 'content-type': 'image/png' },
  });
const viewSimulation = {
  ...simulation,
  network_authoritative_frame_json: () => JSON.stringify({ assets: [assetId] }),
  network_acknowledged_frame: () => {
    throw new Error('No checkpoint in private mode');
  },
  set_network_render_elapsed: () => {
    throw new Error('No simulation in private mode');
  },
};
const viewHost = new NetworkHost(viewSimulation, {
  mode: 'view',
  fetchImpl: async (url, options) => {
    viewCalls.push({ url, options });
    if (url.includes('/assets/')) return assetResponse();
    const request = JSON.parse(options.body);
    return new Response(
      JSON.stringify({ ok: true, result: { generation: 1, action: request.action } }),
    );
  },
});
await viewHost.connect('alice', 'a'.repeat(32));
assert.equal(JSON.parse(viewCalls[0].options.body).action, 'join_view');
await viewHost.poll();
const viewPoll = JSON.parse(viewCalls[1].options.body);
assert.equal(viewPoll.action, 'poll_view');
assert.equal('acknowledged' in viewPoll, false);
assert.equal(viewHost.samplePresentation(), false);
await assert.rejects(viewHost.loadViewAsset('c'.repeat(64)), /allowlist/);
assert.equal(viewCalls.length, 2);
const asset = await viewHost.loadViewAsset(assetId);
assert.deepEqual([...asset.bytes], [1, 2, 3]);
assert.equal(asset.contentType, 'image/png');
const assetCall = viewCalls.at(-1);
assert.equal(assetCall.options.headers.Authorization, `Bearer ${'a'.repeat(32)}`);
assert.equal(assetCall.options.headers['X-Network-Peer'], 'alice');
assert.equal(assetCall.options.headers['X-Network-Generation'], '1');
assert.equal(assetCall.options.redirect, 'error');
assert.equal(assetCall.url.includes('a'.repeat(32)), false);
assetResponse = () => new Response('x', { headers: { 'content-length': '999999999' } });
await assert.rejects(viewHost.loadViewAsset(assetId), /exceeds/);
assetResponse = () => new Response('wrong bytes');
await assert.rejects(viewHost.loadViewAsset(assetId), /SHA256/);
const releaseAssets = [];
assetResponse = () =>
  new Promise((resolve) => {
    releaseAssets.push(resolve);
  });
const pendingAsset = viewHost.loadViewAsset(assetId);
const pendingForeground = viewHost.loadViewAsset(assetId);
await assert.rejects(viewHost.loadViewAsset(assetId), /capacity/);
await viewHost.poll(); // Optional detail must not block input/lease polling.
await viewHost.disconnect();
const staleResults = Promise.all([
  assert.rejects(pendingAsset, /superseded/),
  assert.rejects(pendingForeground, /superseded/),
]);
for (const release of releaseAssets) release(new Response('x'));
await staleResults;
console.log(
  JSON.stringify({
    passed: true,
    cases: [
      'private join/poll',
      'allowlisted authenticated asset',
      'bounded asset',
      'disconnect rejects late asset',
    ],
  }),
);

const travelCalls = [];
const travelHost = new NetworkHost(
  {
    ...viewSimulation,
    network_authoritative_frame_json: () =>
      JSON.stringify({ world: { phase: 'prepared', epoch: 7 } }),
    predict_network_actions: () => {
      throw new Error('Frozen world must not predict');
    },
  },
  {
    mode: 'view',
    fetchImpl: async (_url, options) => {
      const request = JSON.parse(options.body);
      travelCalls.push(request);
      return new Response(JSON.stringify({ ok: true, result: { generation: 1 } }));
    },
  },
);
await travelHost.connect('alice', 'a'.repeat(32));
await travelHost.step({ move_x: 1 });
assert.equal(travelCalls.at(-1).action, 'poll_view');
await travelHost.travelCandidate(7);
assert.equal(travelCalls.at(-1).action, 'prepared_world_view');
assert.equal(travelCalls.at(-1).epoch, 7);
await travelHost.readyForTravel(7);
assert.equal(travelCalls.at(-1).action, 'ready_for_world');
assert.equal(travelCalls.at(-1).epoch, 7);
await travelHost.disconnect();
console.log(
  JSON.stringify({
    passed: true,
    cases: ['frozen world poll only', 'guarded candidate and readiness requests'],
  }),
);
