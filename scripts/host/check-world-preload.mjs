// Host-boundary fault controls. Real Wasm/GPU travel is checked separately.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { WorldAssetPreloader } from '../../web/player-runtime.js';
const originalFetch = globalThis.fetch;
const bytes = Array.from({ length: 6 }, (_, i) => new Uint8Array(8).fill(i));
const ids = bytes.map((value) => createHash('sha256').update(value).digest('hex'));
const contents = new Map(ids.map((id, i) => [id, bytes[i]]));
const plan = (...indices) => ({
  world_revision: 'fixture',
  active_scene: 'A',
  assets: indices.map((i) => ({ id: ids[i], kind: 'texture' })),
});
const make = (options = {}) =>
  new WorldAssetPreloader({ maxBytes: 32, maxAssetBytes: 8, ...options });
const checks = [];
const turn = () => new Promise((resolve) => setTimeout(resolve, 0));
try {
  const calls = [];
  let inFlight = 0,
    peak = 0,
    release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  globalThis.fetch = async (url, { signal }) => {
    calls.push(url);
    inFlight++;
    peak = Math.max(peak, inFlight);
    try {
      await gate;
      signal.throwIfAborted();
      return new Response(contents.get(url.split('/').at(-1)));
    } finally {
      inFlight--;
    }
  };
  const cache = make();
  const loading = cache.start(plan(0, 1, 2, 3, 4));
  // Admission can immediately follow refresh, before a browser/microtask turn.
  const foreground = cache.read(ids[0], `/assets/${ids[0]}`);
  await turn();
  assert.equal(cache.status().in_flight, 2);
  const cancellation = new AbortController();
  const cancelledRead = cache.read(ids[1], `/assets/${ids[1]}`, cancellation.signal);
  cancellation.abort();
  await assert.rejects(cancelledRead, { name: 'AbortError' });
  release();
  assert.deepEqual(new Uint8Array(await foreground), bytes[0]);
  await loading;
  assert.equal(peak, 2);
  assert.equal(calls.length, 4);
  assert.equal(cache.status().resident_bytes, 32);
  assert.equal(cache.status().deferred, 1);
  assert.equal(cache.status().phase, 'partial');
  checks.push(
    'Two concurrent speculative requests, shared foreground fetch, independent foreground cancellation and bounded partial readiness',
  );

  globalThis.fetch = async (url) => {
    calls.push(url);
    return new Response(contents.get(url.split('/').at(-1)));
  };
  await cache.start(plan(2, 3, 4, 5));
  assert.equal(cache.status().resident_bytes, 32);
  assert.equal(cache.status().ready, 4);
  assert.equal(
    calls.length,
    6,
    'Shared dependencies are reused; only obsolete unpinned bytes are evicted',
  );
  for (let i = 0; i < 8; i++) {
    await cache.start(i % 2 ? plan(0, 1) : plan(4, 5));
    assert(cache.status().resident_bytes + cache.status().reserved_bytes <= 32);
  }
  checks.push(
    'Repeated A/B plans keep shared hashes, evict only unpinned bytes and remain within budget',
  );

  const brokenUrl = make({
    assetUrl() {
      throw new Error('URL resolver failed');
    },
  });
  await brokenUrl.start(plan(0));
  assert.equal(brokenUrl.status().reserved_bytes, 0);
  assert.equal(brokenUrl.status().phase, 'partial');
  assert.match(brokenUrl.status().errors[0], /URL resolver/);
  checks.push('A synchronous host URL failure also releases its reservation');

  let lateRelease;
  const late = new Promise((resolve) => {
    lateRelease = resolve;
  });
  globalThis.fetch = async (url) => {
    await late;
    return new Response(contents.get(url.split('/').at(-1)));
  };
  const stale = make();
  const old = stale.start(plan(0, 1));
  await turn();
  stale.cancel({ clear: true });
  const next = stale.start(plan(2));
  assert.equal(
    stale.status().reserved_bytes,
    16,
    'Abort does not release live reader reservations',
  );
  lateRelease();
  await Promise.all([old, next]);
  assert.equal(stale.status().resident_bytes, 8);
  assert.equal(stale.status().ready, 1);
  assert.equal(
    stale.cache.has(ids[0]),
    false,
    'Late bytes cannot repopulate cancelled owner cache',
  );
  checks.push(
    'Cancellation/replacement fences late readers and waits for reservations before new downloads',
  );

  let corrupt = true;
  globalThis.fetch = async (url) =>
    new Response(corrupt ? bytes[5] : contents.get(url.split('/').at(-1)));
  const damaged = make();
  await damaged.start(plan(0));
  assert.equal(damaged.status().phase, 'partial');
  assert.match(damaged.status().errors[0], /SHA256/);
  assert.equal(damaged.status().resident_bytes, 0);
  corrupt = false;
  assert.deepEqual(new Uint8Array(await damaged.read(ids[0], `/assets/${ids[0]}`)), bytes[0]);
  checks.push('Corruption cannot enter cache; actual admission retries failed speculation');

  // Reservations are conservative (maximum response size), not the final small
  // payload size. Finishing one request must wait for its sibling, not drop all
  // remaining work merely because that sibling still holds a reservation.
  globalThis.fetch = async (url) => new Response(contents.get(url.split('/').at(-1)));
  const conservative = make({ maxBytes: 64, maxAssetBytes: 32 });
  await conservative.start(plan(0, 1, 2, 3, 4));
  assert.equal(conservative.status().ready, 5);
  assert.equal(conservative.status().resident_bytes, 40);
  checks.push('Conservative reservations wait for sibling readers before declaring a budget miss');

  let cancelledBody = false;
  globalThis.fetch = async () =>
    new Response(
      new ReadableStream({
        start(controller) {
          controller.enqueue(new Uint8Array(9));
        },
        cancel() {
          cancelledBody = true;
        },
      }),
    );
  await damaged.start(plan(0));
  assert.match(damaged.status().errors[0], /limit/);
  assert(cancelledBody);
  assert.equal(damaged.status().reserved_bytes, 0);
  checks.push('Oversized/chunked responses cancel their body and release reservations');
  cancelledBody = false;
  globalThis.fetch = async () =>
    new Response(
      new ReadableStream({
        cancel() {
          cancelledBody = true;
        },
      }),
      { headers: { 'content-length': '9' } },
    );
  await damaged.start(plan(0));
  assert(cancelledBody, 'Oversized declared length cancels before reading');
  assert.equal(damaged.status().reserved_bytes, 0);

  globalThis.fetch = async (url) => new Response(contents.get(url.split('/').at(-1)));
  const program = make({
    programDependencies: (actual) => {
      assert.deepEqual(actual, bytes[0]);
      return [ids[1], ids[1]];
    },
  });
  const materials = plan(0);
  materials.assets[0].kind = 'material_program';
  await program.start(materials);
  assert.equal(program.status().ready, 2);
  assert.equal(program.status().resident_bytes, 16);
  assert.equal(program.cache.has(ids[1]), true);
  checks.push('Material dependency inspection extends the same bounded deduplicated queue');
  assert.throws(() => program.start({ assets: [{ id: '../bad', kind: 'mesh' }] }), /Invalid/);
  assert.throws(() => make({ concurrency: 3 }), /budget/);
  program.cancel({ clear: true });
  assert.equal(program.status().resident_bytes, 0);
} finally {
  globalThis.fetch = originalFetch;
}
console.log(JSON.stringify({ passed: true, checks }, null, 2));
