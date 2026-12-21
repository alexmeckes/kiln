import assert from 'node:assert/strict';
import { CloudProgressClient } from '../../web/progress-cloud.js';
import { progressRevision } from '../../web/progress-storage.js';
let records = null,
  requestId = null,
  requestBody = null,
  lost = true,
  calls = [];
const fetcher = async (_url, request) => {
  const body = JSON.parse(request.body);
  calls.push(body);
  if (body.action === 'inspect')
    return Response.json({
      ok: true,
      result: {
        account: 'alice',
        game_id: 'fixture.progress',
        slot: 'progress',
        revision: records ? '1' : null,
        content_hash: records ? await progressRevision(records) : null,
        json: records,
      },
    });
  if (requestId === body.request_id) assert.deepEqual(body, requestBody);
  else {
    requestId = body.request_id;
    requestBody = body;
    records = body.save_json;
  }
  if (lost) {
    lost = false;
    throw new Error('Lost committed response');
  }
  return Response.json({
    ok: true,
    result: {
      account: 'alice',
      game_id: 'fixture.progress',
      slot: body.slot,
      request_id: body.request_id,
      revision: '1',
      content_hash: await progressRevision(records),
    },
  });
};
const client = new CloudProgressClient(
  'http://127.0.0.1:4199/cloud-progress',
  'x'.repeat(32),
  'fixture.progress',
  fetcher,
);
assert.equal((await client.inspect('progress')).revision, null);
await assert.rejects(client.mutate('write', 'progress', null, '{"saved":true}'), /Lost/);
assert(client.pending);
const original = structuredClone(client.pending);
await assert.rejects(client.mutate('write', 'progress', null, 'different'), /pending/);
await client.retry();
assert.equal(client.pending, null);
assert.deepEqual(calls.at(-1), original);
assert.equal((await client.inspect('progress')).json, '{"saved":true}');
client.fetcher = async () =>
  Response.json(
    { ok: false, error: { code: 'cloud_conflict', message: 'Review both copies' } },
    { status: 409 },
  );
await assert.rejects(client.mutate('write', 'progress', '1', '{}'), /Review/);
assert.equal(client.pending, null);
client.fetcher = async () =>
  Response.json({
    ok: true,
    result: {
      account: 'alice',
      game_id: 'other',
      slot: 'progress',
      json: null,
      revision: null,
      content_hash: null,
    },
  });
await assert.rejects(client.inspect('progress'), /scope/);
assert.throws(
  () =>
    new CloudProgressClient(
      'https://user:password@example.com/cloud-progress',
      'x'.repeat(32),
      'game',
    ),
  /HTTPS/,
);
assert.throws(
  () => new CloudProgressClient('http://example.com/cloud-progress', 'x'.repeat(32), 'game'),
  /HTTPS/,
);
console.log('Cloud host: lost-response retry identity, conflict, scope and endpoint checks passed');

// Native browser fetch needs its global receiver even when stored on a client.
const originalFetch = globalThis.fetch;
globalThis.fetch = function () {
  assert.equal(this, globalThis);
  return Promise.resolve(
    Response.json({
      ok: true,
      result: {
        account: 'alice',
        game_id: 'fixture.progress',
        slot: 'progress',
        revision: null,
        content_hash: null,
        json: null,
      },
    }),
  );
};
try {
  await new CloudProgressClient(
    'http://127.0.0.1:4199/cloud-progress',
    'x'.repeat(32),
    'fixture.progress',
  ).inspect('progress');
} finally {
  globalThis.fetch = originalFetch;
}
