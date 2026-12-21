// Real game inputs drive audio. Compare complete state and restored continuation.
import assert from 'node:assert/strict';
import { runExampleProbe } from '../dev/example-game-probe.mjs';
import { componentReader } from '../dev/verification-snapshots.mjs';

await runExampleProbe(
  { games: ['lab', 'signal', 'tactics'] },
  ({ game, sim, scenario, advance, step, read, check, snapshot, capture: verifyCapture }) => {
    const mixerId =
      { lab: '89000000', signal: '30000000', tactics: '20000000' }[game] +
      '-0000-4000-8000-000000000997';
    const mixer = componentReader(sim, mixerId, 'engine.audio_mixer_state@1');
    const cues = new Set();
    const music = new Set();
    let peakVoices = 0;
    let ducked = false;
    let savedOverlap = false;
    let savedFade = false;

    function capture(label) {
      const audio = check(mixer);
      const ticks = 60;
      const row = verifyCapture(label, ticks);
      row.active_voices = audio.voices.length;
      row.save_continuation_ticks = ticks;
    }

    const limit = scenario?.ticks || 900;
    for (let tick = 0; tick < limit; tick++) {
      const won = advance();
      const audio = read(mixer);
      peakVoices = Math.max(peakVoices, audio.voices.length);
      audio.decisions.forEach((decision) => {
        if (decision.reason === 'accepted') cues.add(decision.cue);
      });
      music.add(audio.music.current);
      ducked ||= audio.ducks.some((fade) => fade.target < 1);
      if (!savedOverlap && audio.voices.filter((voice) => !voice.music_layer).length >= 2) {
        capture('overlap');
        savedOverlap = true;
      }
      if (
        !savedFade &&
        Object.values(audio.music.layers).some(
          (fade) => fade.elapsed > 0 && fade.elapsed < fade.duration,
        )
      ) {
        capture('music-fade');
        savedFade = true;
      }
      if (won) break;
    }
    // Every workload must reach the actual victory state and finish its fade.
    for (let tail = 0; tail < 60; tail++) {
      step({ actions: {} });
      const audio = read(mixer);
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
      cues.has('step') &&
        cues.has(game === 'signal' ? 'pickup' : game === 'lab' ? 'jump' : 'impact'),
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
    capture('complete');
    return {
      peak_voices: peakVoices,
      ducked,
      cues: [...cues].sort(),
      music_states: [...music].sort(),
      mixer_observation: mixer.stats,
    };
  },
);
