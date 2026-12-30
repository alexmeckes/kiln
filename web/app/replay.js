// Review recordings against a pristine copy of the saved scene. The engine owns
// input validation, execution and hashing. No editor runtime or save slot is used.
import { PLAYTEST_LIMITS, playtestScenario, playtestStateHash } from '../playtest-recorder.js';
import { $, download } from './state.js';
import { mountVisualReview } from './visual-review.js';

const object = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const bytes = (value) => new TextEncoder().encode(JSON.stringify(value)).length;
const brief = (value) => (JSON.stringify(value) ?? 'missing').slice(0, 240);

function suggestedWatch(report, run) {
  if (!run) return '/tick';
  const policy = report.policies?.[run.policy] ?? report;
  const pointer =
    run.selector === 'highest_score'
      ? policy.score_pointer
      : run.outcome === 'win'
        ? policy.win_pointer
        : run.outcome === 'loss'
          ? policy.loss_pointer
          : null;
  return typeof pointer === 'string' && pointer.startsWith('/') ? pointer : '/tick';
}

// A failed engine step can leave a partially mutated runtime. Inspect only
// completed inputs on a fresh instance. Never make a failed run promotable.
function botScenario(report, run) {
  if (!run) return report;
  if (run.path) throw new Error('Open the exported .scenario.json file.');
  if (run.verified === true && run.scenario && !run.failure && run.outcome !== 'fault')
    return run.scenario;
  const { failure, completed_inputs: ticks, completed_hashes: hashes } = run;
  if (
    run.verified !== false ||
    run.outcome !== 'fault' ||
    report.passed !== false ||
    run.scenario ||
    !object(failure) ||
    failure.boundary !== ticks ||
    !Array.isArray(hashes) ||
    hashes.at(-1) !== failure.last_completed_hash
  )
    throw new Error('The episode has no verified replay or complete fault history.');
  return {
    path: report.scene,
    seed: run.seed,
    ticks,
    actions: run.completed_actions,
    assertions: [],
    playtest: { hashes, pauses: [] },
  };
}

// Load the exact replay, never the failing regression, into the preview.
// An engine fault exposes only the verified prefix and cannot be promoted.
function exploration(report) {
  const witness = report.counterexample;
  const proof = witness?.verified;
  const replay = witness?.replay;
  const test = witness?.regression;
  const fault = witness?.kind === 'fault';
  if (
    report.verdict !== 'counterexample' ||
    report.passed !== false ||
    !['invariant', 'assertion', 'fault'].includes(witness?.kind) ||
    proof?.regression_failed !== true ||
    proof.replay_passed !== true ||
    proof.continuation_passed !== true ||
    !Array.isArray(replay?.playtest?.hashes) ||
    proof.replayed_inputs !== replay.ticks ||
    proof.final_state_hash !== replay.playtest.hashes.at(-1) ||
    witness.input_boundary !== replay.ticks + Number(fault)
  )
    throw new Error('This exploration has no verified counterexample.');
  if (
    !fault &&
    (!test ||
      test.path !== replay.path ||
      test.seed !== replay.seed ||
      test.ticks !== replay.ticks ||
      (test.mode ?? 'scene') !== 'scene' ||
      test.platform ||
      test.device_inputs ||
      test.playtest?.hashes ||
      !Array.isArray(test.assertions) ||
      !test.assertions.length ||
      JSON.stringify(test.actions) !== JSON.stringify(replay.actions) ||
      JSON.stringify(test.playtest?.pauses ?? []) !==
        JSON.stringify(replay.playtest.pauses ?? []) ||
      JSON.stringify(test.playtest?.checkpoint) !== JSON.stringify(replay.playtest.checkpoint))
  )
    throw new Error('The regression inputs differ from the recorded counterexample.');
  const pointer = witness.detail?.assertion?.path ?? witness.detail?.path;
  return {
    scenario: replay,
    watch: typeof pointer === 'string' && pointer.startsWith('/') ? pointer : '/tick',
    label: 'Counterexample · ' + (witness.detail?.name ?? witness.kind),
    failure: fault
      ? { boundary: replay.ticks, input: witness.faulting_input, error: witness.detail?.fault }
      : null,
    regression: fault ? null : test,
  };
}

export function readReplay(data, { path, revision, buildId }) {
  const report = data?.ok === true ? data.result : data;
  const capture = data?.format === 'engine-playtest';
  const meta = (capture ? data.metadata : report?.source) ?? {};
  const run = report?.replay;
  const found = report?.schema === 'kiln.exploration@1' ? exploration(report) : null;
  const scenario =
    found?.scenario ??
    (capture
      ? playtestScenario(data, { path: meta.path ?? path, exact: true })
      : botScenario(report, run));
  if (!scenario?.playtest?.hashes)
    throw new Error('Open a recorded scenario, a verified playtest report or a browser recording.');
  if (scenario.path !== path || (meta.scene && meta.scene !== path))
    throw new Error('Open the saved scene for this recording first.');
  if (meta.document_revision && revision && meta.document_revision !== revision)
    throw new Error('This recording belongs to a different scene revision.');
  const recordedBuild = meta.build_id ?? meta.build?.build_id;
  if (recordedBuild && buildId && recordedBuild !== buildId)
    throw new Error('Load the build used for this recording.');
  const { ticks, seed, actions, playtest } = scenario;
  const { hashes, pauses = [], checkpoint } = playtest;
  if ((scenario.mode ?? 'scene') !== 'scene' || scenario.platform || scenario.device_inputs)
    throw new Error('Use kiln scenario for worlds, platform mocks and physical devices.');
  if (
    !Number.isInteger(seed) ||
    seed < 0 ||
    seed > 0xffffffff ||
    (checkpoint && checkpoint.seed !== seed)
  )
    throw new Error('Studio requires a 32-bit seed matching the checkpoint.');
  if (
    !Number.isInteger(ticks) ||
    ticks < 0 ||
    ticks > PLAYTEST_LIMITS.frames ||
    !Array.isArray(actions) ||
    actions.length !== ticks ||
    actions.some(
      (frame) =>
        !object(frame?.actions) ||
        Object.keys(frame).some((key) => !['actions', 'messages'].includes(key)),
    ) ||
    !Array.isArray(hashes) ||
    hashes.length !== ticks + 1 ||
    hashes.some((h) => typeof h !== 'string' || !/^[0-9a-f]{64}$/.test(h)) ||
    !Array.isArray(pauses) ||
    pauses.length > PLAYTEST_LIMITS.pauses ||
    pauses.some(
      (p, i) =>
        !Number.isInteger(p?.at) ||
        p.at < 0 ||
        p.at > ticks ||
        typeof p.paused !== 'boolean' ||
        (i && pauses[i - 1].at > p.at),
    ) ||
    (scenario.checkpoint_at != null &&
      (!Number.isInteger(scenario.checkpoint_at) ||
        scenario.checkpoint_at < 0 ||
        scenario.checkpoint_at > ticks)) ||
    (checkpoint != null && !object(checkpoint)) ||
    Object.keys(playtest).some((key) => !['hashes', 'pauses', 'checkpoint'].includes(key)) ||
    bytes(scenario) > PLAYTEST_LIMITS.bytes
  )
    throw new Error(
      'Expected one resolved action frame per input, ordered pauses and a hash at every boundary.',
    );
  if (found) return found;
  return {
    scenario,
    watch: suggestedWatch(report, run),
    label: run
      ? [run.policy, run.selector, 'episode ' + (run.episode_index + 1), run.outcome]
          .join(' · ')
          .replaceAll('_', ' ')
      : capture
        ? 'Browser recording'
        : 'Recorded scenario',
    failure: capture ? data.failure : (run?.failure ?? null),
  };
}

// Keep at most one private simulation per open recording. Checkpoints are
// created locally, only after verifying the whole prefix, including controls at
// that boundary. They are never supplied by the recording or written to a slot.
const MAX_SEEK_CHECKPOINTS = 48;
const MAX_SEEK_BYTES = 4 * 1024 * 1024;
// Give the editor time to paint and cancel. Nested timers are clamped in
// browsers without scheduler.yield, even when the next task is ready.
function yieldToUI() {
  if (globalThis.scheduler?.yield) return globalThis.scheduler.yield();
  return new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => {
      port1.close();
      port2.close();
      resolve();
    };
    port2.postMessage(null);
  });
}

export function createReplayCursor(Simulation, scene, scenario, indexed = true) {
  // Only this cursor can change the running world. Pin the controls and hashes
  // too, so a caller editing a reviewed case cannot invalidate a verified prefix.
  const { seed, ticks, actions, playtest } = indexed ? structuredClone(scenario) : scenario;
  const { checkpoint, pauses = [], hashes } = playtest;
  const anchors = [];
  let verifiedThrough = -1;
  const spacing = Math.max(30, Math.ceil(ticks / (MAX_SEEK_CHECKPOINTS - 1)));
  let stride = spacing;
  let remaining = MAX_SEEK_BYTES;
  let run, position, pause, restored;
  let generation = 0;

  function dispose() {
    generation++;
    run?.free();
    run = null;
    anchors.length = 0;
    remaining = MAX_SEEK_BYTES;
    stride = spacing;
    verifiedThrough = -1;
  }

  function start() {
    run?.free();
    run = null;
    restored = false;
    const source = JSON.stringify(scene);
    run = checkpoint
      ? Simulation.from_checkpoint(source, JSON.stringify(checkpoint))
      : new Simulation(source, seed);
    position = -1;
    pause = 0;
  }

  function remember(at, json) {
    if (
      !indexed ||
      !remaining ||
      !run.restore_checkpoint ||
      anchors.length >= MAX_SEEK_CHECKPOINTS ||
      (at !== ticks && at % stride) ||
      anchors.at(-1)?.at >= at
    )
      return;
    try {
      json ??= run.checkpoint_json();
    } catch {
      // An intermediate boundary need not be saveable to play the recording.
      // Always require the actual checkpoint of a requested frame below.
      remaining = 0;
      return;
    }
    // Charge two bytes per UTF-16 code unit and spread large saves across the
    // whole recording. Oversize worlds can still advance the live cursor.
    const size = json.length * 2;
    if (size > remaining) {
      remaining = 0;
      return;
    }
    const capacity = Math.floor(MAX_SEEK_BYTES / size);
    if (capacity > 1) stride = Math.max(stride, Math.ceil(ticks / (capacity - 1)));
    remaining -= size;
    anchors.push({ at, pause, json });
  }

  function positionFor(target) {
    if (!run || position === null) return start();
    // Restoring a save resets the runtime's validation schedule. A first pass
    // through new inputs must always follow the original schedule from zero.
    if (target > verifiedThrough) {
      if (restored) start();
      return;
    }
    const anchor = anchors.findLast((entry) => entry.at <= target);
    if (position <= target && (!anchor || position >= anchor.at)) return;
    if (!anchor) return start();
    restored = true;
    run.restore_checkpoint(anchor.json);
    if (playtestStateHash(run) !== hashes[anchor.at])
      throw new Error('Restored checkpoint differs from the recording.');
    position = anchor.at;
    pause = anchor.pause;
  }

  async function seek(target, current = () => true) {
    if (!Number.isInteger(target) || target < 0 || target > ticks)
      throw new Error('Select an input boundary in the recording.');
    const version = ++generation;
    const check = () => {
      if (version !== generation || !current())
        throw new DOMException('Replay superseded', 'AbortError');
    };
    async function advance() {
      check();
      let deadline = performance.now() + 12;
      for (let steps = 0; position < target; steps++) {
        if (steps && (steps >= 30 || performance.now() >= deadline)) {
          await yieldToUI();
          check();
          steps = 0;
          deadline = performance.now() + 12;
        }
        const at = position + 1;
        // A failed step or hash check may leave a changed world. A second
        // seek can run before this promise settles and disposes of it.
        position = null;
        if (at) {
          try {
            run.action_step(1, JSON.stringify(actions[at - 1]));
          } catch (error) {
            throw new Error(
              'Input ' + at + ' failed after ' + (at - 1) + ' completed inputs. ' + error,
            );
          }
        }
        while (pauses[pause]?.at === at) run.set_player_paused(pauses[pause++].paused);
        const actual = playtestStateHash(run);
        if (actual !== hashes[at]) {
          return { at, tick: JSON.parse(run.state_json()).tick, expected: hashes[at], actual };
        }
        position = at;
        if (at > verifiedThrough) {
          verifiedThrough = at;
          if (at !== target) remember(at);
        }
      }
      const snapshot = JSON.parse(run.state_json());
      if (snapshot.state_hash !== hashes[target])
        throw new Error('The requested frame differs from the verified state.');
      // The preview needs this save anyway. Keep the verified end of the
      // recording handy for returning to a failure after inspecting its cause.
      const json = run.checkpoint_json();
      if (!restored) remember(target, json);
      return {
        at: target,
        frame: {
          scene,
          snapshot,
          checkpoint: JSON.parse(json),
          identity: {
            session_id: 'Playtest',
            generation: target,
            tick: snapshot.tick,
            state_hash: hashes[target],
          },
        },
      };
    }
    try {
      let result;
      try {
        positionFor(target);
        result = await advance();
        check();
      } catch (error) {
        check();
        if (!restored) throw error;
      }
      if (restored && !result?.frame) {
        // Only a clean replay may report a difference. Retry once without
        // hints if restore rejected the save or its continuation diverged.
        anchors.length = 0;
        remaining = 0;
        start();
        result = await advance();
        check();
      }
      if (!result.frame) dispose();
      return result;
    } catch (error) {
      // A superseding seek owns the cursor as soon as this one yields.
      if (version === generation) dispose();
      throw error;
    }
  }

  return { seek, dispose };
}

// One-shot verification always starts from the original scene or supplied save.
export async function replayTo(Simulation, scene, scenario, target, current) {
  const cursor = createReplayCursor(Simulation, scene, scenario, false);
  try {
    return await cursor.seek(target, current);
  } finally {
    cursor.dispose();
  }
}

export function watchedValue(snapshot, pointer) {
  if (
    !pointer.startsWith('/') ||
    /~(?![01])/.test(pointer) ||
    new TextEncoder().encode(pointer).length > 4096
  )
    throw new Error('Use a JSON pointer such as /tick.');
  let value = snapshot;
  for (const token of pointer.slice(1).split('/')) {
    const key = token.replaceAll('~1', '/').replaceAll('~0', '~');
    if (
      (!object(value) && !Array.isArray(value)) ||
      !Object.hasOwn(value, key) ||
      (Array.isArray(value) && !/^(0|[1-9]\d*)$/.test(key))
    )
      return undefined;
    value = value[key];
  }
  return value;
}

// Preserve the exact start and controls. The expected behavior replaces both
// the reproduction assertion and the old per-boundary hashes.
export function reviewedScenario(scenario, pointer, op, expected) {
  watchedValue({}, pointer);
  if (!['eq', 'gte', 'lte'].includes(op)) throw new Error('Choose a comparison.');
  const value = JSON.parse(expected, (_, v) => {
    if (
      typeof v === 'number' &&
      (!Number.isFinite(v) || (Number.isInteger(v) && !Number.isSafeInteger(v)))
    )
      throw new Error('Use finite numbers and exact integers in the expected value.');
    return v;
  });
  if (op !== 'eq' && !Number.isFinite(value))
    throw new Error('Ordered comparisons require a numeric value.');
  const { path, seed, ticks, actions, checkpoint_at, playtest } = scenario;
  return {
    path,
    seed,
    ticks,
    actions,
    checkpoint_at: checkpoint_at ?? Math.floor(ticks / 2),
    playtest: { checkpoint: playtest.checkpoint, pauses: playtest.pauses ?? [] },
    assertions: [{ path: pointer, op, value }],
  };
}

export function mountReplay({
  state,
  Simulation,
  hydrate,
  latest,
  api,
  loadedBuildId,
  previewDebugFrame,
  playtest,
}) {
  const field = (id) => $('replay-' + id);
  const pointer = () => field('pointer').value;
  let generation = 0,
    currentRun,
    frame,
    explanation = 0,
    idle;
  function releaseCursor() {
    clearTimeout(idle);
    currentRun?.cursor?.dispose();
    if (currentRun) currentRun.cursor = null;
  }
  function releaseAfterIdle() {
    clearTimeout(idle);
    idle = setTimeout(releaseCursor, 60_000);
  }
  window.addEventListener('pagehide', releaseCursor);
  function status(message, error = false) {
    field('status').textContent = String(message).slice(0, 800);
    field('status').classList.toggle('error', error);
  }
  function failed(error) {
    status(error?.message ?? error, true);
  }
  const visual = mountVisualReview({ state, api, status, failed });
  function checkSource() {
    if (
      !currentRun ||
      state.path !== currentRun.path ||
      state.revision !== currentRun.revision ||
      state.scene !== currentRun.authored ||
      state.pending ||
      state.dirty
    ) {
      releaseCursor();
      throw new Error('The scene changed. Reopen the recording against a saved scene.');
    }
  }
  function displayValue() {
    explanation++;
    field('writer').textContent = '';
    field('writer').title = '';
    field('jump').hidden = true;
    field('value').textContent = '';
    field('explain').disabled = field('save').disabled = true;
    field('preview').disabled = !frame;
    field('regression').disabled =
      !frame || !currentRun?.regression || frame.identity.generation !== currentRun.scenario.ticks;
    if (!frame) return;
    try {
      const value = watchedValue(frame.snapshot, pointer());
      field('value').textContent = brief(value);
      field('explain').disabled = !state.connected || !state.revision;
      field('explain').title = state.connected
        ? ''
        : 'Connect to the project service to trace writers.';
      field('save').disabled =
        !!currentRun.failure || frame.identity.generation !== currentRun.scenario.ticks;
    } catch (error) {
      field('value').textContent = error.message;
    }
  }
  function move(at) {
    field('at').value = field('scrub').value = String(at);
  }
  async function seek(at) {
    const version = ++generation;
    frame = null;
    displayValue();
    field('tick').textContent = '';
    try {
      checkSource();
      clearTimeout(idle);
      const { scenario, scene, failure } = currentRun;
      currentRun.cursor ??= createReplayCursor(Simulation, scene, scenario);
      status('Checking input ' + at + '…');
      const result = await currentRun.cursor.seek(at, () => version === generation);
      if (version !== generation) return;
      checkSource();
      move(result.at);
      if (!result.frame) {
        field('tick').textContent = 'Tick ' + result.tick;
        status(
          `First difference at input ${result.at} · expected ${result.expected} · got ${result.actual} · ${brief(scenario.actions[result.at - 1])}`,
          true,
        );
        return;
      }
      frame = result.frame;
      field('tick').textContent = `of ${scenario.ticks} · tick ${frame.snapshot.tick}`;
      displayValue();
      const input = at ? brief(scenario.actions[at - 1]) : 'Initial state';
      const controls = scenario.playtest.pauses
        ?.filter((p) => p.at === at)
        .map((p) => (p.paused ? 'paused' : 'resumed'))
        .join(' → ');
      const note = failure
        ? ` · Failed after ${failure.boundary} inputs` +
          (failure.reproduced === true
            ? ' · Same fault on retry'
            : failure.reproduced === false
              ? ` · Retry differed at input ${failure.divergence?.boundary ?? failure.boundary}`
              : '') +
          (failure.input ? ` · Attempted ${brief(failure.input)}` : '') +
          (failure.error ? ' · ' + String(failure.error) : '')
        : '';
      status(
        `Hashes match through input ${at} · ${input}` + (controls ? ' · ' + controls : '') + note,
        !!failure,
      );
    } catch (error) {
      if (version === generation) failed(error);
    } finally {
      if (version === generation) releaseAfterIdle();
    }
  }

  async function open(load) {
    const version = ++generation;
    releaseCursor();
    currentRun = frame = null;
    visual.setReplay(null);
    field('controls').hidden = true;
    field('title').textContent = '';
    field('expected').value = '';
    field('op').value = 'eq';
    field('review').open = false;
    status('Reading recording…');
    try {
      if (!state.ready || !state.scene || state.dirty || state.pending)
        throw new Error('Open a saved scene and finish any pending edits first.');
      const { path, revision, scene: authored } = state;
      const data = await load();
      if (version !== generation) return;
      if (!data) throw new Error('No recent browser recording on this device.');
      const recording = readReplay(data, { path, revision, buildId: loadedBuildId });
      const scene = structuredClone(authored);
      await hydrate(scene);
      if (version !== generation) return;
      currentRun = { ...recording, path, revision, authored, scene };
      visual.setReplay(data);
      checkSource();
      const { scenario, label } = recording;
      field('title').textContent = label + ' · seed ' + scenario.seed;
      field('pointer').value = recording.watch;
      field('regression').hidden = !recording.regression;
      field('at').max = field('scrub').max = String(scenario.ticks);
      field('controls').hidden = false;
      move(scenario.ticks);
      await seek(scenario.ticks);
    } catch (error) {
      if (version === generation) failed(error);
    }
  }
  field('load').onclick = () => field('file').click();
  field('latest').onclick = () => open(latest);
  field('file').onchange = () => {
    const file = field('file').files[0];
    field('file').value = '';
    if (file)
      open(async () => {
        if (file.size > PLAYTEST_LIMITS.bytes)
          throw new Error('Replay files must fit within 8 MiB.');
        return JSON.parse(await file.text());
      });
  };
  field('scrub').oninput = () => {
    generation++;
    releaseAfterIdle();
    frame = null;
    displayValue();
    field('at').value = field('scrub').value;
    field('tick').textContent = '';
    status('Release to replay.');
  };
  field('scrub').onchange = () => seek(field('scrub').valueAsNumber);
  field('at').onchange = () => seek(field('at').valueAsNumber);
  field('pointer').oninput = () => {
    field('expected').value = '';
    displayValue();
  };
  field('preview').onclick = async () => {
    try {
      checkSource();
      if (playtest.recorder.active || (state.playing && !state.exactPreview))
        throw new Error('Stop the live game and finish recording before previewing.');
      await previewDebugFrame(frame);
    } catch (error) {
      failed(error);
    }
  };
  field('explain').onclick = async () => {
    const id = ++explanation;
    field('explain').disabled = true;
    const writer = field('writer');
    writer.textContent = 'Tracing the last change…';
    try {
      checkSource();
      const boundary = frame.identity.generation;
      const why = await api('/api/why', {
        scenario: currentRun.scenario,
        boundary,
        pointer: pointer(),
        document_revision: currentRun.revision,
      });
      if (explanation !== id) return;
      checkSource();
      if (
        why.source.document_revision !== currentRun.revision ||
        why.requested_boundary !== boundary ||
        why.requested_tick !== frame.snapshot.tick ||
        why.target_pointer !== pointer()
      )
        throw new Error('The native trace belongs to a different frame.');
      const at = why.changed_at_boundary;
      writer.title = why.summary;
      writer.textContent =
        at == null
          ? why.summary
          : [
              'Input ' + at,
              brief(why.before) + ' → ' + brief(why.after),
              why.writer?.script_label,
              why.writer?.system ?? why.writer?.kind,
              why.writer?.mutation_op,
            ]
              .filter(Boolean)
              .join(' · ');
      if (Number.isInteger(at) && at >= 0 && at < boundary) {
        field('jump').textContent = 'Go to input ' + at;
        field('jump').hidden = false;
        field('jump').onclick = () => seek(at);
      }
    } catch (error) {
      if (explanation === id) writer.textContent = String(error?.message ?? error);
    } finally {
      if (explanation === id) field('explain').disabled = false;
    }
  };
  field('regression').onclick = () => {
    try {
      checkSource();
      if (!currentRun.regression || frame?.identity.generation !== currentRun.scenario.ticks)
        throw new Error('Replay the complete counterexample first.');
      download(
        'counterexample.scenario.json',
        JSON.stringify(currentRun.regression) + '\n',
        'application/json',
      );
      status('Downloaded the failing scenario. Run it with kiln scenario to check your fix.');
    } catch (error) {
      failed(error);
    }
  };
  field('save').onclick = () => {
    try {
      checkSource();
      if (!frame || currentRun.failure || frame.identity.generation !== currentRun.scenario.ticks)
        throw new Error('Select the end of a completed recording first.');
      if (!field('expected').value.trim())
        throw new Error('Enter the intended final value as JSON.');
      const request = reviewedScenario(
        currentRun.scenario,
        pointer(),
        field('op').value,
        field('expected').value,
      );
      download(
        'playtest-regression.scenario.json',
        JSON.stringify(request) + '\n',
        'application/json',
      );
      status('Downloaded a candidate. Run it with kiln scenario before adding it to engine.toml.');
    } catch (error) {
      failed(error);
    }
  };
}
