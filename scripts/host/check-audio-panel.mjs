import assert from 'node:assert/strict';
import { AudioPanel, initialAudioMixer } from '../../web/audio-panel.js';

const guard = {
  connected: true,
  path: 'scene.json',
  documentId: 'scene',
  revision: 'revision',
  catalog: 'catalog',
  selected: 'mixer',
};
const observation = {
  path: guard.path,
  document_id: guard.documentId,
  document_revision: guard.revision,
  validation_catalog: guard.catalog,
};
const candidate = initialAudioMixer('asset');
const report = {
  ...observation,
  entity: 'mixer',
  ticks: 12,
  candidate_component: { 'engine.audio_mixer@1': candidate },
  operations: [{ op: 'component.add', component: 'engine.audio_mixer@1', value: candidate }],
  preview: {
    mix: { clock: 12, voices: [], buses: { master: 1 } },
    decisions: [{ reason: 'cooldown' }],
  },
};
function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
function element(name) {
  return {
    dataset: { audio: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener() {},
    replaceChildren(...children) {
      this.children = children;
      this.value = children[0]?.value || '';
    },
  };
}
function fixture() {
  const names = [
    'refresh',
    'entity',
    'candidate',
    'commands',
    'ticks',
    'bus',
    'gain',
    'mute',
    'solo',
    'trigger',
    'transition',
    'fade',
    'clear',
    'preview',
    'audition',
    'stop',
    'apply',
    'status',
    'cue',
    'music',
    'at',
    'position',
    'quantize',
    'duration',
    'target',
    'mix',
    'receipts',
  ];
  const controls = Object.fromEntries(names.map((name) => [name, element(name)]));
  const root = {
    querySelectorAll: () => Object.values(controls),
    ownerDocument: { createElement: () => element() },
  };
  const context = { ...guard },
    requests = [],
    writes = [],
    auditions = [],
    errors = [];
  let stops = 0,
    publishFailure;
  const panel = new AudioPanel({
    root,
    context: () => context,
    api: (path, request) => {
      const pending = deferred();
      requests.push({ path, request, ...pending });
      return pending.promise;
    },
    publish: async (value) => {
      writes.push(value);
      if (publishFailure) throw publishFailure;
    },
    audition: async (mix) => {
      auditions.push(mix);
    },
    stop: () => stops++,
    onError: (error) => errors.push(error),
  });
  panel.sourceObservation = observation;
  controls.entity.value = 'mixer';
  controls.candidate.value = JSON.stringify(candidate);
  controls.commands.value = '[]';
  controls.ticks.value = '12';
  controls.at.value = '0';
  controls.duration.value = '6';
  controls.quantize.value = '12';
  controls.bus.value = 'effects';
  controls.target.value = '0.3';
  controls.cue.value = 'preview';
  controls.position.value = '';
  return {
    panel,
    controls,
    context,
    requests,
    writes,
    auditions,
    errors,
    stops: () => stops,
    failPublish: (error) => {
      publishFailure = error;
    },
  };
}
async function prepared() {
  const f = fixture(),
    pending = f.panel.preview();
  f.requests[0].resolve(report);
  await pending;
  return f;
}
{
  const f = fixture();
  f.context.revision = 'changed';
  await assert.rejects(() => f.panel.preview(), /older scene observation/);
  assert.equal(
    f.requests.length,
    0,
    'Candidate guards are never replaced with a newer observation.',
  );
}
for (const change of [
  (f) => f.panel.invalidate(),
  (f) => {
    f.context.catalog = 'changed';
  },
  (f) => {
    f.context.path = 'other';
  },
]) {
  const f = fixture(),
    pending = f.panel.preview();
  change(f);
  f.requests[0].resolve(report);
  await pending;
  assert.equal(f.panel.observation().can_apply, false);
  assert.equal(f.auditions.length, 0);
}
{
  const f = await prepared();
  assert.equal(f.requests[0].path, '/api/audio');
  assert.equal(f.requests[0].request.document_revision, observation.document_revision);
  assert.equal(f.requests[0].request.validation_catalog, observation.validation_catalog);
  assert.equal(f.panel.observation().can_apply, true);
  assert.equal(f.auditions.length, 0, 'Preview inspection never plays audio without a gesture.');
  await f.panel.audition();
  assert.deepEqual(f.auditions, [report.preview.mix]);
  f.context.revision = 'changed';
  await assert.rejects(() => f.panel.apply(), /stale/);
  assert.equal(f.writes.length, 0);
}
{
  const f = await prepared();
  f.failPublish(new Error('Uncertain transaction: retry original request.'));
  await assert.rejects(() => f.panel.apply(), /Uncertain transaction/);
  assert.equal(f.writes[0], report);
  assert.equal(f.requests.length, 1);
  assert.equal(
    f.panel.sourceObservation,
    observation,
    'Uncertain publication preserves original candidate and guards.',
  );
}
{
  const f = fixture(),
    pending = f.panel.preview();
  f.requests[0].resolve({ ...report, operations: [] });
  await pending;
  assert.equal(f.panel.observation().can_apply, false);
  await assert.rejects(() => f.panel.apply(), /no source changes/);
  await f.panel.audition();
  assert.equal(f.auditions.length, 1, 'Unchanged authored mixers remain auditionable.');
}
{
  const f = fixture(),
    pending = f.panel.preview();
  f.requests[0].reject(new Error('Invalid music layer'));
  await assert.rejects(() => pending, /Invalid music layer/);
  assert.equal(f.panel.observation().can_apply, false);
  assert.equal(f.writes.length, 0);
}
{
  const f = await prepared(),
    pending = deferred();
  f.panel.auditionFrame = () => pending.promise;
  const audition = f.panel.audition();
  f.panel.invalidate();
  const stops = f.stops();
  pending.resolve();
  await audition;
  assert.equal(
    f.stops(),
    stops,
    'Invalidation already cancelled the superseded device generation.',
  );
}
{
  const f = await prepared();
  f.controls.gain.value = '0.7';
  f.controls.mute.checked = true;
  f.panel.editBus();
  assert.equal(JSON.parse(f.controls.candidate.value).buses.effects.gain, 0.7);
  assert.equal(JSON.parse(f.controls.candidate.value).buses.effects.mute, true);
  assert.equal(f.panel.observation().can_apply, false);
  f.controls.at.value = '6';
  f.panel.appendCommand('play');
  f.controls.at.value = '2';
  f.panel.appendCommand('bus');
  const commands = JSON.parse(f.controls.commands.value);
  assert.deepEqual(
    commands.map((c) => c.at),
    [2, 6],
  );
  assert.equal(commands[1].cue, 'preview');
  f.controls.commands.value = JSON.stringify(
    Array(128).fill({ action: 'play', at: 0, cue: 'preview' }),
  );
  assert.throws(() => f.panel.appendCommand('play'), /128/);
}
{
  const f = fixture();
  f.context.selectedEntity = { label: 'Audio anchor', components: {} };
  f.context.defaultAudio = 'first-wav';
  const pending = f.panel.refresh();
  assert.equal(
    f.controls.preview.disabled,
    true,
    'Refresh disables preview until its new observation arrives.',
  );
  f.requests[0].resolve({ ...observation, mixers: [] });
  await pending;
  assert.equal(JSON.parse(f.controls.candidate.value).cues.preview.variants[0].asset, 'first-wav');
  assert.equal(
    f.controls.preview.disabled,
    false,
    'Selected anchors can create their first mixer.',
  );
}

{
  const f = await prepared();
  const oldDecode = deferred();
  let active = null,
    auditions = 0,
    stops = 0;
  f.panel.stopAudio = () => {
    active = null;
    stops++;
  };
  f.panel.auditionFrame = async () => {
    active = ++auditions === 1 ? 'A' : 'B';
    if (auditions === 1) await oldDecode.promise;
  };
  const old = f.panel.audition();
  assert.equal(active, 'A');
  f.panel.invalidate();
  assert.equal(active, null, 'Invalidating draft A immediately cancels its graph.');
  f.panel.report = { ...report, ticks: 13 };
  await f.panel.audition();
  assert.equal(active, 'B');
  oldDecode.resolve();
  await old;
  assert.equal(active, 'B', 'Late audition A must not stop newer audition B.');
  assert.equal(stops, 1);
  f.panel.invalidate();
  assert.equal(active, null, 'The current audition still cancels on draft changes.');
}

{
  const f = await prepared(),
    decode = deferred();
  f.panel.auditionFrame = () => decode.promise;
  const pending = f.panel.audition();
  f.panel.stopAudition();
  const stopped = f.stops();
  assert.equal(f.controls.status.textContent, 'Audition stopped.');
  decode.resolve();
  await pending;
  assert.equal(f.stops(), stopped);
  assert.equal(
    f.controls.status.textContent,
    'Audition stopped.',
    'Cancelled completion cannot claim to be playing.',
  );
}
console.log(
  JSON.stringify({
    ok: true,
    scope: 'audio-authoring-guards-commands-isolated-audition-and-uncertain-publication',
  }),
);
