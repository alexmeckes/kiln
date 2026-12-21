// Verify sprite clips, complete native/Wasm captures and saved continuations.
import assert from 'node:assert/strict';
import { runExampleProbe } from '../dev/example-game-probe.mjs';

await runExampleProbe(
  { games: ['lab', 'tactics'], animation: true },
  ({ scenario, courier, advance, read, capture, snapshot, snapshotReads }) => {
    const clips = new Set();
    function verifyCapture(label, goals) {
      const ticks = 30;
      const row = capture(label, ticks, goals);
      row.exact_save_continuation_ticks = ticks;
    }
    if (courier) {
      let airborne = false;
      let walking = false;
      for (let tick = 0; tick < 900; tick++) {
        const won = advance();
        const clip = read(courier.animation).clip;
        clips.add(clip);
        if (clip === 'walk' && !walking) {
          walking = true;
          verifyCapture('walking');
        }
        if (clip === 'jump' && tick > 40 && !airborne) {
          airborne = true;
          verifyCapture('airborne');
        }
        if (won) break;
      }
      const course = read(courier.course);
      assert.equal(course.won, true, JSON.stringify(course));
      assert.equal(course.deaths, 0);
      assert.equal(course.collected.length, 3);
      assert.ok(walking && airborne);
      assert.ok(clips.has('cheer'));
      verifyCapture('complete');
    } else {
      assert.ok(scenario.assertions.length > 0, 'The campaign must declare its finish conditions');
      const seen = new Set();
      for (let tick = 0; tick < scenario.ticks; tick++) {
        advance();
        for (const entity of Object.values(snapshot().scene.entities)) {
          if (!entity.components['tactics.unit@1']) continue;
          const animation = entity.components['engine.sprite_animation_state@1'];
          assert.ok(animation, 'Every live unit uses an authored animation template');
          clips.add(animation.clip);
          if (['walk', 'attack'].includes(animation.clip) && !seen.has(animation.clip)) {
            seen.add(animation.clip);
            verifyCapture(animation.clip);
          }
        }
      }
      assert.ok(clips.has('walk') && clips.has('attack') && clips.has('idle'));
      // Both hosts could agree on a lost campaign. Require the authored goals.
      verifyCapture('campaign', scenario.assertions);
      assert.equal(snapshotReads(), scenario.ticks, 'Inspect all units once per live tick');
    }
    return { clips: [...clips].sort() };
  },
);
