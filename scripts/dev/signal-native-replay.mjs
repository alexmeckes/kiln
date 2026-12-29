// Replay the Wasm mission prefix with two trusted release CLIs. Keep the
// temporary scene outside any project that could redirect both to one worker.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, isAbsolute, join } from 'node:path';
import { same } from '../verify-simulation.mjs';

const sides = ['before', 'after'];
const corruptAt = 11;
const corruptHash = '0'.repeat(64);

// A scenario with checkpoint_at compares the two final snapshots. To catch
// transient restore errors, run the saved checkpoint as its own playtest with
// the original boundary hash before consuming the first remaining input.
export function restoredReplayRequest(request, save) {
  const checkpoint = save.checkpoint;
  const at = checkpoint.tick;
  assert(Number.isInteger(at) && at > 0 && at < request.ticks);
  assert.equal(checkpoint.seed, request.seed);
  return {
    ...request,
    ticks: request.ticks - at,
    actions: request.actions.slice(at),
    playtest: { checkpoint, hashes: request.playtest.hashes.slice(at) },
  };
}

export function validateNativeReplay({
  status,
  envelope,
  request,
  expected,
  simulation,
  referenceCatalog,
  checkpoint,
  negative = false,
}) {
  assert.equal(status, negative ? 1 : 0, 'Unexpected native exit status');
  assert.equal(envelope?.ok, true, 'Native scenario request failed');
  const result = envelope.result;
  // Hash indices count inputs in this request. The simulation clock and the
  // /tick assertion keep counting from startup, even on a restored suffix.
  const boundary = negative ? corruptAt : request.ticks;
  const tick = (request.playtest.checkpoint?.tick ?? 0) + boundary;
  const hash = request.playtest.hashes[boundary];
  assert.equal(result?.passed, !negative, 'Unexpected native replay verdict');
  // Every scenario, including a deliberate divergence, returns its running
  // catalog. Only the identity pinned by each publication may differ.
  const { application_identity: identity, ...catalog } = result.catalog ?? {};
  assert.match(simulation, /^[a-f0-9]{64}$/, 'Missing native simulation identity');
  assert.equal(identity, simulation, 'Native application differs from the verified release');
  assert(
    Array.isArray(catalog.systems) && catalog.systems.length > 0,
    'Missing native system schedule',
  );
  if (referenceCatalog !== undefined) same(referenceCatalog, catalog, 'Native replay catalog');
  assert.equal(result.requested_ticks, request.ticks);
  assert.equal(result.seed, request.seed);
  assert.equal(result.tick, tick);
  assert.equal(result.state_hash, hash);
  assert.equal(result.snapshot?.tick, tick);
  assert.equal(result.snapshot.state_hash, hash);
  assert.equal(result.snapshot.fault, null);
  if (negative) {
    assert.equal(result.fault?.code, 'playtest_divergence');
    assert.equal(result.fault.input_boundary, corruptAt);
    assert.equal(result.fault.tick, tick);
    assert.equal(result.fault.expected, corruptHash);
    assert.equal(result.fault.actual, hash);
    assert.notEqual(hash, corruptHash);
    return catalog;
  }
  assert.equal(result.fault, null);
  assert.equal(result.assertions?.length, request.assertions.length);
  assert(
    result.assertions.every((assertion) => assertion.passed === true),
    'Failed native assertion',
  );
  // Use the verifier's numeric semantics and bounded first-difference path.
  same(expected, result.snapshot, 'Native replay');
  const saved = result.continuation;
  if (checkpoint === undefined) {
    assert(saved === undefined, 'Unexpected save in native replay');
    return catalog;
  }
  assert.equal(saved?.passed, true, 'Native save replay failed');
  assert.equal(saved.fault, null);
  assert.equal(saved.checkpoint_at, checkpoint);
  assert.equal(saved.save?.checkpoint?.tick, checkpoint);
  assert.equal(saved.continued_input_frames, request.ticks - checkpoint);
  same(expected, saved.restored_snapshot, 'Native restored replay');
  return catalog;
}

function median(values) {
  const sorted = values.toSorted((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
}

function checkOutsideProject(directory) {
  for (let path = directory; ; path = dirname(path)) {
    assert(
      !existsSync(join(path, 'engine.toml')),
      'Native fixture must be outside a manifest project',
    );
    if (path === dirname(path)) return;
  }
}

export function compareNativeReplays({
  executables,
  builds,
  scene,
  request,
  expected,
  checkpoint,
  pairs = 6,
}) {
  assert(sides.every((side) => isAbsolute(executables[side])));
  assert.notEqual(executables.before, executables.after);
  assert.equal(request.path, 'scenes/main.scene.json');
  assert.equal(request.actions.length, request.ticks);
  assert.equal(request.checkpoint_at, undefined);
  assert(Number.isInteger(checkpoint) && checkpoint > 0 && checkpoint < request.ticks);
  assert(Number.isSafeInteger(pairs) && pairs > 0);
  const hashes = request.playtest.hashes;
  assert.equal(hashes.length, request.ticks + 1);
  assert(hashes.every((hash) => typeof hash === 'string' && /^[a-f0-9]{64}$/.test(hash)));
  assert(request.ticks > corruptAt && hashes[corruptAt] !== corruptHash);
  assert.equal(expected.state_hash, hashes.at(-1));
  const timed = Buffer.from(JSON.stringify(request));
  const saved = JSON.stringify({ ...request, checkpoint_at: checkpoint });
  const corrupt = JSON.stringify({
    ...request,
    playtest: { ...request.playtest, hashes: hashes.with(corruptAt, corruptHash) },
  });
  const root = realpathSync(tmpdir());
  checkOutsideProject(root);
  const fixture = mkdtempSync(join(root, 'signal-replay-'));
  try {
    mkdirSync(join(fixture, 'scenes'));
    const source = join(fixture, request.path);
    writeFileSync(source, scene, { flag: 'wx' });
    const args = ['--compact-json', 'scenario', '--project', fixture, '--request', '-'];
    let referenceCatalog;
    function run(side, input, validation = {}) {
      checkOutsideProject(fixture);
      const start = performance.now();
      const child = spawnSync(executables[side], args, {
        cwd: fixture,
        input,
        maxBuffer: 64 * 1024 * 1024,
        timeout: 200_000,
      });
      const elapsed = performance.now() - start;
      if (child.error) throw child.error;
      assert(child.status !== null, side + ' native replay terminated by ' + child.signal);
      let envelope;
      try {
        envelope = JSON.parse(child.stdout);
      } catch {
        throw new Error(side + ' invalid native output: ' + child.stderr.toString().slice(0, 500));
      }
      const catalog = validateNativeReplay({
        status: child.status,
        envelope,
        request,
        expected,
        simulation: builds[side].simulation,
        referenceCatalog,
        ...validation,
      });
      referenceCatalog ??= catalog;
      return { elapsed, continuation: envelope.result.continuation };
    }

    for (const side of sides) {
      const { continuation } = run(side, saved, { checkpoint });
      const resumed = restoredReplayRequest(request, continuation.save);
      run(side, JSON.stringify(resumed), { request: resumed });
      run(side, corrupt, { negative: true });
    }
    const rows = [];
    for (let pair = 0; pair < pairs; pair++) {
      const order = pair % 2 ? ['after', 'before'] : ['before', 'after'];
      const row = { order };
      for (const side of order) row[side + '_ms'] = run(side, timed).elapsed;
      row.reduction_percent = 100 * (1 - row.after_ms / row.before_ms);
      rows.push(row);
    }
    assert(readFileSync(source, 'utf8') === scene, 'Native scene changed during replay');
    return {
      passed: true,
      scope:
        'End-to-end native scenario CLI elapsed time, including process startup and output. Save and corrupt-hash checks excluded.',
      boundaries_per_replay: hashes.length,
      save_replays: {
        passed: true,
        count: sides.length,
        checkpoint_at: checkpoint,
        continued_input_frames: request.ticks - checkpoint,
        boundaries_per_replay: request.ticks - checkpoint + 1,
      },
      corrupt_hash: {
        passed: true,
        count: sides.length,
        input_boundary: corruptAt,
        code: 'playtest_divergence',
      },
      pairs: rows,
      summary: {
        median_ms: {
          before: median(rows.map((row) => row.before_ms)),
          after: median(rows.map((row) => row.after_ms)),
        },
        median_reduction_percent: median(rows.map((row) => row.reduction_percent)),
      },
    };
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
}
