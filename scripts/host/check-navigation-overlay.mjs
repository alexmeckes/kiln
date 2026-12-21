import assert from 'node:assert/strict';
import { NavigationOverlay, NAVIGATION_OVERLAY_LIMITS } from '../../web/navigation-overlay.js';

function fixture() {
  const operations = [];
  const context = Object.fromEntries(
    ['setTransform', 'clearRect', 'beginPath', 'moveTo', 'lineTo', 'stroke', 'arc', 'fill'].map(
      (method) => [method, (...args) => operations.push([method, ...args])],
    ),
  );
  const canvas = {
    width: 100,
    height: 100,
    clientWidth: 100,
    clientHeight: 100,
    getContext: () => context,
  };
  const status = {};
  const overlay = new NavigationOverlay(canvas, status);
  let queries = 0;
  const world = {
    tick: 12,
    scope: 'navigation_followers_world_space',
    agents: [
      {
        id: 'actor',
        position: [1, 0, 1],
        destination: [8, 0, 8],
        state: {
          status: 'following',
          reason: 'route ready',
          waypoint: 1,
          planned_tick: 4,
          replan_count: 1,
          blocked_ticks: 0,
          requested_destination: [8, 0, 8],
          route: {
            waypoints: [
              [1, 0, 1],
              [4, 0, 1],
              [8, 0, 8],
            ],
            goal: { projection: { point: [8, 0, 8] } },
          },
          last_motion: { requested: [0.1, 0, 0], applied: [0.1, 0, 0] },
        },
      },
    ],
  };
  const simulation = {
    navigation_state_json: () => {
      queries++;
      return JSON.stringify(world);
    },
  };
  const renderer = {
    project_world_points: (input) =>
      JSON.stringify(JSON.parse(input).map(([x, , z]) => [x / 10, z / 10, 0.5])),
  };
  return {
    overlay,
    canvas,
    status,
    operations,
    world,
    simulation,
    renderer,
    queries: () => queries,
  };
}

let checks = 0;
{
  const f = fixture(),
    before = structuredClone(f.world);
  f.overlay.update(f.simulation, f.renderer);
  assert.equal(f.queries(), 0, 'Disabled overlay must not query simulation');
  f.overlay.setEnabled(true);
  const view = f.overlay.update(f.simulation, f.renderer);
  assert.equal(view.agents[0].projected_segments, 2);
  assert.equal(view.tick, 12);
  assert.match(f.status.textContent, /1 following/);
  assert.deepEqual(f.world, before);
  view.agents[0].last_motion.requested[0] = 999;
  assert.equal(f.overlay.observation().agents[0].last_motion.requested[0], 0.1);
  f.overlay.setEnabled(false);
  assert.equal(f.canvas.hidden, true);
  assert.equal(f.overlay.observation().agents.length, 0);
  checks++;
}
{
  const f = fixture();
  f.overlay.setEnabled(true);
  f.renderer.project_world_points = (input) =>
    JSON.stringify(JSON.parse(input).map((_, i) => (i === 1 ? null : [0.5, 0.5, 0.5])));
  assert.equal(
    f.overlay.update(f.simulation, f.renderer).agents[0].projected_segments,
    0,
    'Never connect a path across a clipped point',
  );
  f.simulation.navigation_state_json = () => {
    throw new Error('Replaced owner');
  };
  const missing = f.overlay.update(f.simulation, f.renderer);
  assert.equal(missing.agents.length, 0, 'Query failure clears the old route');
  assert.match(missing.error, /Replaced owner/);
  checks++;
}
{
  const f = fixture();
  f.overlay.setEnabled(true);
  f.world.agents[0].state.route.waypoints = Array.from({ length: 200 }, (_, i) => [i, 0, 0]);
  f.world.agents = Array.from({ length: 30 }, (_, i) => ({
    ...structuredClone(f.world.agents[0]),
    id: `actor-${i}`,
  }));
  const view = f.overlay.update(f.simulation, f.renderer);
  assert.equal(view.agents.length, NAVIGATION_OVERLAY_LIMITS.agents);
  assert.equal(view.agents[0].displayed_points, NAVIGATION_OVERLAY_LIMITS.waypoints);
  assert.equal(view.truncated, true);
  assert.match(f.status.textContent, /display limit/);
  checks++;
}
{
  const f = fixture();
  f.overlay.setEnabled(true);
  f.world.agents[0].state.status = 'unreachable';
  f.world.agents[0].state.route = null;
  const view = f.overlay.update(f.simulation, f.renderer);
  assert.equal(view.agents[0].projected_segments, 0);
  assert.equal(view.agents[0].status, 'unreachable');
  f.world.agents[0].position[0] = Infinity;
  assert.ok(f.overlay.update(f.simulation, f.renderer).error);
  checks++;
}
console.log(`Navigation overlay: ${checks} host cases passed (no GPU or simulation proof).`);
