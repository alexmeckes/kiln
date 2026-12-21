import assert from 'node:assert/strict';
import { RendererRecovery } from '../../web/renderer-recovery.js';

function fixture(options = {}) {
  const listeners = new Map();
  let resets = 0;
  const recovery = new RendererRecovery(
    { addEventListener: (name, f) => listeners.set(name, f) },
    {
      ...options,
      onContextLost: () => resets++,
    },
  );
  return { recovery, listeners, resets: () => resets };
}
const renderer = () => ({
  render_status_json: () => '{"status":"ready"}',
  free() {
    this.freed = true;
  },
});
{
  const { recovery, listeners, resets } = fixture();
  let prevented = false;
  listeners.get('webglcontextlost')({
    preventDefault() {
      prevented = true;
    },
  });
  assert.ok(prevented);
  assert.equal(resets(), 1, 'context loss releases held device input');
  assert.ok(recovery.lost(renderer()));
  let creates = 0,
    admitted = false,
    published = false;
  const candidate = renderer();
  const pending = recovery.recover({
    create: async () => {
      creates++;
      return candidate;
    },
    admit: async () => {
      admitted = true;
    },
    publish: (value) => {
      assert.ok(admitted);
      assert.equal(value, candidate);
      published = true;
    },
  });
  assert.equal(creates, 0, 'wait for WebGL restoration');
  assert.equal(recovery.recover({}), pending, 'one reconstruction at a time');
  listeners.get('webglcontextrestored')();
  assert.ok(recovery.lost(renderer()), 'restoration still requires GPU reconstruction');
  await pending;
  assert.ok(published);
  assert.equal(candidate.freed, undefined);
}
{
  const { recovery } = fixture({ maximum: 1 });
  const candidate = renderer();
  await assert.rejects(
    recovery.recover({
      create: async () => candidate,
      admit: async () => {
        throw Error('admission');
      },
      publish: () => assert.fail('unadmitted'),
    }),
    /admission/,
  );
  assert.ok(candidate.freed);
  await assert.rejects(recovery.recover({}), /limit/);
}
{
  const { recovery } = fixture({ timeoutMs: 10 });
  let release;
  const delayed = new Promise((resolve) => {
    release = resolve;
  });
  const candidate = renderer();
  await assert.rejects(
    recovery.recover({
      create: () => delayed,
      admit: () => assert.fail('expired'),
      publish: () => assert.fail('expired'),
    }),
    /timed out/,
  );
  release(candidate);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.ok(candidate.freed, 'late device is disposed without publication');
}
{
  const { recovery } = fixture({ timeoutMs: 10 });
  const candidate = renderer();
  let aborted = false;
  await assert.rejects(
    recovery.recover({
      create: async () => candidate,
      admit: async (_, { signal }) => {
        await new Promise((resolve) =>
          signal.addEventListener(
            'abort',
            () => {
              aborted = true;
              resolve();
            },
            { once: true },
          ),
        );
      },
      publish: () => assert.fail('timed-out admission must not publish'),
    }),
    /timed out/,
  );
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.ok(aborted, 'timeout aborts in-flight content admission');
  assert.ok(candidate.freed);
}
console.log('Renderer recovery host checks passed');
