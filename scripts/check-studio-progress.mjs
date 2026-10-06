import { sessionStatus } from '../web/player-runtime.js';
// Exercise actual Studio draw admission and read-only benchmark telemetry.
// This is a host contract test, not evidence of GPU completion or display presentation.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('../web/app.js', import.meta.url), 'utf8');
const first = source.indexOf('function drawSubmitted(');
const last = source.indexOf('if (!playMode)', first);
assert(first >= 0 && last > first);
const functions = source.slice(first, last);
function fixture() {
  let clock = 10,
    draws = 0,
    failDraw = false;
  const state = {
    renderer: {
      draw() {
        if (failDraw) throw new Error('Injected draw failure');
        draws++;
      },
      missing_assets: () => '[]',
      missing_textures: () => '[]',
    },
    ready: true,
    connected: true,
    applicationIdentity: 'factory-a',
    path: 'scenes/main.scene.json',
    revision: 'scene-a',
    playing: false,
    running: false,
    busy: false,
    pending: null,
    assetLoading: null,
    assetError: false,
    submittedFrames: 0,
    firstSubmittedAt: null,
    lastSubmittedAt: null,
    frames: 0,
    lastUi: 100,
    build: { build_id: 'build-a', source_hash: 'factory-a', status: 'ready', mutable: {} },
  };
  const context = vm.createContext({
    sessionStatus,
    gameHost: { deviceState: () => ({}) },
    runtimeGeneration: { generation: 0 },
    state,
    performance: { now: () => clock, timeOrigin: 12345 },
    live: () => ({}),
    resize() {},
    requestAnimationFrame() {},
    fail() {},
    updateTransport() {},
    lastTime: 0,
    accumulator: 0,
  });
  vm.runInContext(functions, context);
  return {
    state,
    call: (code) => vm.runInContext(code, context),
    clock: (value) => {
      clock = value;
    },
    failDraw: () => {
      failDraw = true;
    },
    draws: () => draws,
  };
}
let checks = 0;
{
  const f = fixture();
  f.call('animate(100)');
  assert.equal(f.draws(), 1);
  assert.equal(f.state.submittedFrames, 1);
  assert.equal(f.state.firstSubmittedAt, 10);
  assert.equal(f.state.lastSubmittedAt, 10);
  f.clock(20);
  f.call('animate(101)');
  assert.equal(f.state.submittedFrames, 2);
  assert.equal(f.state.firstSubmittedAt, 10);
  assert.equal(f.state.lastSubmittedAt, 20);
  checks++;
}
{
  const f = fixture();
  f.state.assetLoading = {};
  f.call('animate(100)');
  assert.equal(f.state.frames, 1, 'Animation callbacks can run without a submitted draw');
  assert.equal(f.state.submittedFrames, 0);
  assert.equal(f.state.firstSubmittedAt, null);
  assert.equal(f.draws(), 0);
  checks++;
}
{
  const f = fixture();
  f.failDraw();
  f.call('animate(100)');
  assert.equal(f.state.assetError, true);
  assert.equal(f.state.submittedFrames, 0, 'Failed draw must not count as submitted');
  assert.equal(f.state.lastSubmittedAt, null);
  checks++;
}
{
  const f = fixture();
  const before = JSON.stringify(f.state);
  const result = f.call('studioProgress()');
  assert.equal(result.application_identity, 'factory-a');
  assert.equal(result.browser_time_origin_ms, 12345);
  assert.equal(result.observed_at_ms, 10);
  assert.equal(result.submitted_frames, 0);
  assert.equal(JSON.stringify(f.state), before, 'Observation must not modify Studio');
  result.build.source_hash = 'mutated-result';
  assert.equal(
    f.state.build.source_hash,
    'factory-a',
    'Telemetry must not expose mutable build state',
  );
  assert(!('mutable' in result.build));
  checks++;
}
assert(source.includes('progress: studioProgress'));
assert.equal(
  (source.match(/state\.renderer\.draw\(/g) || []).length,
  1,
  'All Studio draws must pass through the submission observation helper',
);
console.log(
  JSON.stringify(
    {
      ok: true,
      checks,
      scope: 'Studio successful-draw admission and read-only telemetry; no physical-present claim',
    },
    null,
    2,
  ),
);
