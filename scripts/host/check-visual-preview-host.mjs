import assert from 'node:assert/strict';
import { VisualPreview } from '../../web/visual-preview.js';

function fixture() {
  let overrides = null;
  const simulation = {
    set_visual_overrides(json) {
      const candidate = JSON.parse(json);
      if (candidate.invalid) throw new Error('invalid target');
      overrides = candidate;
    },
    clear_visual_overrides() {
      overrides = null;
    },
    visual_overrides_json: () =>
      JSON.stringify({ active: overrides !== null, overrides, reason: null }),
    current_tick: () => 30,
  };
  const context = {
    ready: true,
    simulation,
    generation: 7,
    busy: false,
    recording: false,
    authoringGuard: { document_revision: 'original' },
  };
  let fail = false,
    draws = 0;
  const preview = new VisualPreview({
    context: () => context,
    present: () => {
      draws++;
      if (fail) {
        fail = false;
        throw new Error('device failure');
      }
    },
  });
  const request = (value) => ({
    runtime_generation: context.generation,
    preview_revision: preview.observe().preview_revision,
    overrides: value,
  });
  return {
    preview,
    context,
    request,
    fail: () => {
      fail = true;
    },
    draws: () => draws,
  };
}
const f = fixture();
const original = f.preview.observe();
const accepted = f.preview.replace(f.request({ ui: { label: { text: 'Preview' } } }));
assert.equal(accepted.tick, 30);
assert.equal(accepted.preview_revision, 1);
assert.equal(accepted.active, true);
f.context.authoringGuard.document_revision = 'changed';
assert.equal(f.preview.observe().authoring_guard.document_revision, 'original');
assert.throws(() => f.preview.replace({ ...original, overrides: {} }), /Expected|Stale/);
const prior = f.preview.observe();
assert.throws(() => f.preview.replace(f.request({ invalid: true })), /invalid target/);
assert.deepEqual(f.preview.observe(), prior);
f.fail();
assert.throws(
  () => f.preview.replace(f.request({ ui: { label: { text: 'Failed' } } })),
  /device failure/,
);
assert.deepEqual(f.preview.observe(), prior);
assert.equal(f.draws(), 3); // Accepted + failed submission + rollback.
for (const key of ['busy', 'recording']) {
  f.context[key] = true;
  assert.throws(() => f.preview.replace(f.request({})), /progress|recording/);
  f.context[key] = false;
}
const stale = f.request({});
f.context.generation++;
assert.throws(() => f.preview.replace(stale), /Stale/);
assert.equal(f.preview.replace(f.request(null)).active, false);
assert.equal(f.preview.observe().authoring_guard, null);
assert.equal(f.preview.observe().preview_revision, 2);
console.log(
  'Visual preview: guarded replacement, rejection, rollback, pinned source guards and revert passed.',
);
