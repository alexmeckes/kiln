// Real game inputs drive audio; compare complete state and restored continuation.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import { loadGamePublication } from './game-conformance.mjs';
import { argumentsMap } from './performance-browser.mjs';
import { componentReader, snapshotWriter } from './verification-snapshots.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
const snapshots = snapshotWriter(options);
const game = String(options.get('game') || 'lab');
assert.ok(
  options.has('output') && ['lab', 'signal', 'tactics'].includes(game),
  'Use --game lab|signal|tactics --output NEW_DIRECTORY [--gzip-snapshots]',
);
const project = resolve(
  root,
  'examples',
  { lab: 'engine-lab', signal: 'action-game', tactics: 'tactics-game' }[game],
);
const output = resolve(String(options.get('output')));
mkdirSync(dirname(output), { recursive: true });
mkdirSync(output);
const record = (name, value) =>
  writeFileSync(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
const { build, WasmSimulation } = await loadGamePublication(project);
const path = game === 'lab' ? 'scenes/sprites.scene.json' : 'scenes/main.scene.json';
const source = readFileSync(resolve(project, path), 'utf8');
const sim = new WasmSimulation(source, 17);
const hero = '89000000-0000-4000-8000-000000000002';
const mixerId =
  { lab: '89000000', signal: '30000000', tactics: '20000000' }[game] +
  '-0000-4000-8000-000000000997';
const tape = [],
  captures = [],
  cues = new Set(),
  music = new Set();
let peakVoices = 0,
  ducked = false,
  savedOverlap = false,
  savedFade = false;
const snapshot = () => JSON.parse(sim.state_json());
const mixer = componentReader(sim, mixerId, 'engine.audio_mixer_state@1');

function courierInput(state) {
  const course = state.resources['lab.course_state@1'];
  const components = state.scene.entities[hero].components;
  const [x] = components['engine.transform3d@1'].translation;
  const target = [-9, -3.5, 8, 12.5][Math.min(course.collected.length, 3)];
  const move = x < target - 0.12 ? 1 : x > target + 0.12 ? -1 : 0;
  const jump =
    components['engine.character_motor2d@1'].grounded &&
    ((x > -6.2 && x < -4.8) || (x > 1.1 && x < 3.1));
  return { actions: { 'lab.move': move, 'lab.jump': Number(jump) } };
}

function capture(label, expected = snapshot()) {
  const audio = mixer.check(expected);
  const request = {
    path,
    seed: 17,
    ticks: tape.length,
    actions: tape,
    assertions: [{ path: '/tick', op: 'eq', value: tape.length }],
  };
  record(`${label}.request.json`, request);
  const native = JSON.parse(
    execFileSync(
      build.native,
      ['scenario', '--project', project, '--request', resolve(output, `${label}.request.json`)],
      { maxBuffer: 64 * 1024 * 1024 },
    ),
  );
  if (native.ok !== true) assert.fail(JSON.stringify(native));
  assert.equal(native.result.passed, true);
  assert.deepEqual(native.result.snapshot, expected, `${label}: complete native/Wasm state`);
  const nativePath = snapshots.write(resolve(output, `${label}.native.json`), native);
  const restored = sim.saved_candidate(sim.save_game(`Audio ${label}`));
  // Replay a fresh runtime without restoration: two restored copies would not
  // detect an omitted transient state that affects later ticks.
  const original = new WasmSimulation(source, 17);
  try {
    for (const frame of tape) original.action_step(1, JSON.stringify(frame));
    assert.deepEqual(JSON.parse(original.checkpoint_json()), JSON.parse(sim.checkpoint_json()));
    assert.deepEqual(JSON.parse(restored.checkpoint_json()), JSON.parse(sim.checkpoint_json()));
    let uninterrupted = game === 'lab' ? JSON.parse(original.state_json()) : undefined;
    for (let tick = 0; tick < 60; tick++) {
      const input = JSON.stringify(game === 'lab' ? courierInput(uninterrupted) : { actions: {} });
      original.action_step(1, input);
      restored.action_step(1, input);
      uninterrupted = JSON.parse(original.state_json());
      assert.deepEqual(JSON.parse(restored.state_json()), uninterrupted);
      assert.deepEqual(
        JSON.parse(restored.checkpoint_json()),
        JSON.parse(original.checkpoint_json()),
      );
    }
  } finally {
    restored.free();
    original.free();
  }
  captures.push({
    label,
    native: nativePath,
    tick: tape.length,
    state_hash: expected.state_hash,
    active_voices: audio.voices.length,
    save_continuation_ticks: 60,
  });
}

try {
  assertLoadedApplicationIdentity(JSON.parse(sim.catalog_json()).application_identity, build);
  const scenario =
    game === 'lab'
      ? null
      : JSON.parse(
          readFileSync(
            resolve(
              project,
              game === 'signal' ? 'tests/mission.scenario.json' : 'tests/campaign.scenario.json',
            ),
            'utf8',
          ),
        );
  const limit = scenario?.ticks || 900;
  // The live courier controller needs both course resources and components.
  // Reuse its last full observation until the next step.
  let courseState = game === 'lab' ? snapshot() : undefined;
  for (let tick = 0; tick < limit; tick++) {
    const input = courseState
      ? courierInput(courseState)
      : scenario.actions[tick] || { actions: {} };
    tape.push(input);
    sim.action_step(1, JSON.stringify(input));
    if (courseState) courseState = snapshot();
    const audio = courseState ? mixer.fromSnapshot(courseState) : mixer.read();
    peakVoices = Math.max(peakVoices, audio.voices.length);
    audio.decisions.forEach((decision) => {
      if (decision.reason === 'accepted') cues.add(decision.cue);
    });
    music.add(audio.music.current);
    ducked ||= audio.ducks.some((fade) => fade.target < 1);
    if (!savedOverlap && audio.voices.filter((voice) => !voice.music_layer).length >= 2) {
      capture('overlap', courseState);
      savedOverlap = true;
    }
    if (
      !savedFade &&
      Object.values(audio.music.layers).some(
        (fade) => fade.elapsed > 0 && fade.elapsed < fade.duration,
      )
    ) {
      capture('music-fade', courseState);
      savedFade = true;
    }
    if (courseState?.resources['lab.course_state@1'].won) break;
  }
  // Every workload must reach the actual victory state and finish its fade.
  for (let tail = 0; tail < 60; tail++) {
    tape.push({ actions: {} });
    sim.action_step(1, JSON.stringify({ actions: {} }));
    const audio = mixer.read();
    music.add(audio.music.current);
    if (
      !savedFade &&
      Object.values(audio.music.layers).some(
        (fade) => fade.elapsed > 0 && fade.elapsed < fade.duration,
      )
    ) {
      capture('music-fade');
      savedFade = true;
    }
  }
  assert.ok(
    cues.has('step') && cues.has(game === 'signal' ? 'pickup' : game === 'lab' ? 'jump' : 'impact'),
    [...cues].join(','),
  );
  assert.ok(ducked, 'Game effects duck the music bus');
  assert.ok(savedOverlap && savedFade, 'Save during overlapping effects and a music crossfade');
  assert.ok(music.has('exploration') && music.has('victory'), [...music].join(','));
  const final = snapshot();
  const finalMusic = mixer.fromSnapshot(final).music;
  assert.equal(finalMusic.current, 'victory');
  assert.equal(finalMusic.pending, null);
  assert.ok(Object.values(finalMusic.layers).every((fade) => fade.elapsed === fade.duration));
  assert.equal(
    game === 'lab'
      ? final.resources['lab.course_state@1'].won
      : final.resources[game === 'signal' ? 'signal.state@1' : 'tactics.state@1'].phase,
    game === 'lab' ? true : 'complete',
  );
  capture('complete', final);
  record('tape.json', { path, seed: 17, ticks: tape.length, actions: tape });
  const report = {
    ok: true,
    game,
    build_id: build.build_id,
    profile: build.profile,
    ticks: tape.length,
    peak_voices: peakVoices,
    ducked,
    cues: [...cues].sort(),
    music_states: [...music].sort(),
    mixer_observation: mixer.stats,
    snapshot_storage: snapshots.stats,
    captures,
  };
  record('report.json', report);
  console.log(JSON.stringify(report, null, 2));
} finally {
  sim.free();
}
