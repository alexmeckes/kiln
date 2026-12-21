// Signal Run controller transitions, including two interrupted save continuations.
import { runSceneCheck } from '../dev/game-conformance.mjs';

const PLAYER = '30000000-0000-4000-8000-000000000001';
const RIG = '30000000-0000-4000-8000-000000000002';
const continuation = (tick) => ({ move_x: tick < 10 ? -0.4 : 0, jump: tick === 60 ? 1 : 0 });

await runSceneCheck(
  {
    format: 'signal-animation-controller-conformance-v1',
    scene: 'scenes/main.scene.json',
    scope:
      'Complete native/Wasm snapshots at each named controller phase. Save continuations compare complete uninterrupted/restored Wasm snapshots and checkpoint bytes. The engine fixture covers native restored continuations separately.',
  },
  ({ component, step, advance, until, compare, saveContinuation }) => {
    const controller = component(RIG, 'engine.animation_controller_state@1');
    const motor = component(PLAYER, 'engine.character_motor@1');
    const pose = (label, state) => compare(label, controller, 'state', state);

    advance(5);
    pose('idle', 'idle');
    advance(12, { move_x: -1 });
    pose('walk', 'locomotion');
    advance(9, { move_x: -1, sprint: 1 });
    pose('sprint', 'sprint');
    step({ jump: 1 });
    pose('jump', 'jump');
    saveContinuation('jump', 80, continuation);
    until(motor, (m) => !m.grounded && m.vertical_velocity < 0, 'fall', 180);
    pose('fall', 'fall');
    until(motor, (m) => m.grounded, 'landing', 180);
    pose('land', 'land');
    step({ attack: 1 });
    pose('pulse-interruption', 'pulse');
    saveContinuation('pulse-interruption', 80, continuation);
    advance(45);
    pose('idle-after-pulse', 'idle');
  },
);
