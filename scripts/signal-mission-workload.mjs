// This module runs unchanged in Node and in a loopback browser tab. Keep file
// I/O, browser setup and report aggregation in benchmark-signal-wasm.mjs.
const sides = ['before', 'after'];

export function warmMission(create, inputs, count, checkIdentity) {
  const sim = create();
  try {
    checkIdentity(JSON.parse(sim.catalog_json()).application_identity);
    for (const input of inputs.slice(0, count)) sim.action_step(1, input);
  } finally {
    sim.free();
  }
}

function checkedState(sim, tick, final = false) {
  const state = JSON.parse(sim.state_json());
  if (state.tick !== tick || state.fault !== null)
    throw new Error('Fault or wrong tick at ' + tick);
  if (final && state.resources['signal.state@1'].phase !== 'complete') {
    throw new Error('Mission did not complete');
  }
  return state;
}

function compareAt(sims, tick, final = false) {
  const state = JSON.stringify(checkedState(sims.before, tick, final));
  if (JSON.stringify(checkedState(sims.after, tick, final)) !== state)
    throw new Error('Different snapshots at ' + tick);
  return state;
}

function checkedDigestState(sim, tick, side, hash) {
  const state = checkedState(sim, tick);
  if (typeof hash !== 'string' || !/^[a-f0-9]{64}$/.test(hash) || hash !== state.state_hash)
    throw new Error(side + ' state_hash disagrees with snapshot or is invalid at ' + tick);
  return state;
}

async function digest(text) {
  const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
  return Array.from(new Uint8Array(bytes), (byte) => byte.toString(16).padStart(2, '0')).join('');
}

// Keep the historical 1..N sequence digest comparable. A host-specific
// difference at startup can disappear on the first tick, so compare it too.
export function checkDigestSequence(reference, run) {
  if (!reference.initial_state_hash || run.initial_state_hash !== reference.initial_state_hash)
    throw new Error('Initial state digest changed between runs');
  if (!reference.state_hashes_sha256 || run.state_hashes_sha256 !== reference.state_hashes_sha256)
    throw new Error('Digest sequence changed');
}

// Check the restored boundary before advancing. A later tick could erase a
// restore error. Full mission runs also support releases without state_hash().
function replaySaves(sims, saves, inputs, checkpoint, { midpoint, end, complete, hashes }) {
  for (const side of sides) {
    const restored = sims[side].saved_candidate(saves[side]);
    try {
      for (let tick = checkpoint; tick <= inputs.length; tick++) {
        if (tick > checkpoint) restored.action_step(1, inputs[tick - 1]);
        const final = tick === inputs.length;
        if (!hashes && tick !== checkpoint && !final) continue;
        const state = hashes
          ? checkedDigestState(restored, tick, side + ' restored', restored.state_hash())
          : checkedState(restored, tick, complete && final);
        if (hashes && state.state_hash !== hashes[tick])
          throw new Error(side + ' save digest diverged at ' + tick);
        if ((tick === checkpoint || final) && JSON.stringify(state) !== (final ? end : midpoint))
          throw new Error(side + ' save diverged at ' + tick);
      }
    } finally {
      restored.free();
    }
  }
}

// Time the first digest after stepping, before any snapshot can warm a cache.
// The prefix ends before mission completion. Compare complete states at the
// save point and the end, and check the digest against each tick's snapshot.
export async function runDigestPair(factories, inputs, checkpoint, warmup, onRecording) {
  const sims = {};
  const samples = { before: [], after: [] };
  const saves = {};
  const order = [...sides];
  const hashes = [];
  let midpoint, end;
  try {
    for (const side of sides) sims[side] = factories[side]();
    // Boundary zero is part of the playtest recording. It stays outside the
    // timing, the alternating input order and the ticks 1..N sequence hash.
    for (let tick = 0; tick <= inputs.length; tick++) {
      const observed = {};
      for (const side of order) {
        const sim = sims[side];
        if (tick === 0) {
          observed[side] = sim.state_hash();
          continue;
        }
        sim.action_step(1, inputs[tick - 1]);
        const start = performance.now();
        const hash = sim.state_hash();
        const elapsed = performance.now() - start;
        if (tick > warmup) samples[side].push(elapsed);
        observed[side] = hash;
      }
      if (tick > 0) order.reverse();

      let boundary;
      for (const side of sides) {
        const state = checkedDigestState(sims[side], tick, side, observed[side]);
        if (tick === 0 || tick === checkpoint || tick === inputs.length) {
          const full = JSON.stringify(state);
          if (boundary !== undefined && boundary !== full)
            throw new Error('Different snapshots at ' + tick);
          boundary = full;
        }
      }
      if (observed.before !== observed.after) throw new Error('Different digests at ' + tick);
      hashes.push(observed.before);
      if (tick === checkpoint) {
        midpoint = boundary;
        for (const side of sides) saves[side] = sims[side].save_game('Digest checkpoint');
      }
      if (tick === inputs.length) end = boundary;
    }
    replaySaves(sims, saves, inputs, checkpoint, { midpoint, end, complete: false, hashes });
    if (onRecording) onRecording({ hashes: hashes.slice(), expected: JSON.parse(end) });
  } finally {
    for (const sim of Object.values(sims)) sim.free();
  }
  return {
    pair: 0,
    initial_state_hash: hashes[0],
    midpoint_sha256: await digest(midpoint),
    final_sha256: await digest(end),
    state_hashes_sha256: await digest(hashes.slice(1).join('')),
    save_replayed: true,
    samples,
  };
}

export async function runMissionPair(factories, inputs, checkpoint, pair, profile = false) {
  const sims = {};
  const samples = { before: [], after: [] };
  const saves = {};
  const order = [...sides];
  let midpoint, end, profiles;
  try {
    for (const side of sides) {
      sims[side] = factories[side]();
      if (profile) sims[side].set_profiling(true);
    }
    for (let tick = 0; tick < inputs.length; tick++) {
      // Alternate the leading build every 12 frames and reverse it next pair.
      if (tick % 12 === 0 && (tick > 0 || pair % 2)) order.reverse();
      for (const side of order) {
        const sim = sims[side];
        const start = profile ? 0 : performance.now();
        sim.action_step(1, inputs[tick]);
        if (!profile) samples[side].push(performance.now() - start);
      }
      if (tick + 1 === checkpoint) {
        midpoint = compareAt(sims, checkpoint);
        if (pair === 0) {
          for (const side of sides) saves[side] = sims[side].save_game('Mission midpoint');
        }
      }
    }
    end = compareAt(sims, inputs.length, true);
    if (profile) {
      profiles = {};
      for (const side of sides) profiles[side] = JSON.parse(sims[side].runtime_profile_json());
    }
    if (pair === 0) replaySaves(sims, saves, inputs, checkpoint, { midpoint, end, complete: true });
  } finally {
    for (const sim of Object.values(sims)) sim.free();
  }
  // Keep full snapshots in their host. Only small digests and timings cross Playwright.
  return {
    pair,
    midpoint_sha256: await digest(midpoint),
    final_sha256: await digest(end),
    save_replayed: pair === 0,
    samples,
    profiles,
  };
}
