// Signal Run detours, unreachable destinations and bounded physical blockage.
import assert from 'node:assert/strict';
import { runSceneCheck } from '../dev/game-conformance.mjs';

const ACTOR = '30000000-0000-4000-8000-000000000980';

await runSceneCheck(
  {
    format: 'signal-navigation-conformance-v1',
    scene: 'scenes/navigation.scene.json',
    scope:
      'Complete native/Wasm snapshots at detour, arrival, return, unreachable and blocked states. Save continuation compares full uninterrupted/restored Wasm snapshots and checkpoint bytes. The game test covers native restored continuation separately.',
  },
  ({ component, step, advance, until, restart, compare, saveContinuation }) => {
    const agent = component(ACTOR, 'engine.navigation_agent_state@1');
    const status = (label, expected) => compare(label, agent, 'status', expected);
    const waitFor = (expected, label) =>
      until(agent, (value) => value.status === expected, label, 600);

    step({ nav_detour: 1 });
    advance(79);
    const detour = status('halfway-detour', 'following');
    assert.ok(detour.route.waypoints.length > 2);
    saveContinuation('halfway-detour', 120);
    waitFor('arrived', 'detour arrival');
    status('detour-arrived', 'arrived');
    step({ nav_return: 1 });
    waitFor('arrived', 'home arrival');
    status('returned-home', 'arrived');

    restart();
    step({ nav_unreachable: 1 });
    const island = status('disconnected-island', 'unreachable');
    assert.equal(island.route.status, 'disconnected');

    restart();
    step({ nav_block: 1 });
    step({ nav_detour: 1 });
    waitFor('blocked', 'bounded physical blockage');
    const blocked = status('physical-blocked', 'blocked');
    assert.ok(blocked.replan_count <= 2);
  },
);
