// Presentation only. Routes, statuses and movement receipts come from Rust;
// this module neither computes paths nor supplies simulation input.
export const NAVIGATION_OVERLAY_LIMITS = Object.freeze({ agents: 16, waypoints: 128 });

const COLORS = Object.freeze({
  following: '#57e1f5',
  arrived: '#87eda0',
  blocked: '#ff8493',
  unreachable: '#ffce73',
});
const point = (value) =>
  Array.isArray(value) &&
  value.length === 3 &&
  value.every((n) => Number.isFinite(n) && Math.abs(n) <= 100000);

export class NavigationOverlay {
  constructor(canvas, status = null) {
    this.canvas = canvas;
    this.context = canvas.getContext('2d');
    this.status = status;
    this.enabled = false;
    this.last = { enabled: false, agents: [], truncated: false, error: null };
    this.clear();
  }

  setEnabled(enabled) {
    this.enabled = Boolean(enabled);
    this.clear();
    return this.enabled;
  }

  clear() {
    this.context?.setTransform(1, 0, 0, 1, 0, 0);
    this.context?.clearRect(0, 0, this.canvas.width, this.canvas.height);
    this.canvas.hidden = !this.enabled;
    if (this.status) {
      this.status.hidden = !this.enabled;
      this.status.textContent = this.enabled ? 'Navigation routes: waiting for runtime' : '';
    }
    this.last = { enabled: this.enabled, agents: [], truncated: false, error: null };
  }

  observation() {
    return structuredClone(this.last);
  }

  update(simulation, renderer) {
    if (!this.enabled) return this.observation();
    // A failed or replaced runtime never leaves its previous route on screen.
    this.clear();
    try {
      if (!this.context) throw new Error('Canvas overlay is unavailable');
      if (!simulation?.navigation_state_json || !renderer?.project_world_points)
        throw new Error('Loaded runtime does not expose navigation observations');
      const view = JSON.parse(simulation.navigation_state_json());
      if (!Array.isArray(view.agents)) throw new Error('Invalid navigation observation');
      const width = Math.max(1, this.canvas.clientWidth);
      const height = Math.max(1, this.canvas.clientHeight);
      const ratio = Math.min(globalThis.devicePixelRatio || 1, 2);
      this.canvas.width = Math.min(4096, Math.ceil(width * ratio));
      this.canvas.height = Math.min(4096, Math.ceil(height * ratio));
      this.context.setTransform(this.canvas.width / width, 0, 0, this.canvas.height / height, 0, 0);
      this.context.lineWidth = 3;
      this.context.lineJoin = 'round';
      this.context.lineCap = 'round';
      this.last.tick = view.tick;
      this.last.scope = view.scope;
      this.last.truncated = view.agents.length > NAVIGATION_OVERLAY_LIMITS.agents;
      for (const agent of view.agents.slice(0, NAVIGATION_OVERLAY_LIMITS.agents)) {
        this.last.agents.push(this.drawAgent(agent, renderer, width, height));
      }
      const counts = new Map();
      for (const agent of this.last.agents)
        counts.set(agent.status, (counts.get(agent.status) || 0) + 1);
      if (this.status) {
        const labels = [...counts].map(([name, count]) => `${count} ${name}`).join(' · ');
        this.status.textContent =
          `Navigation routes · tick ${view.tick}: ${labels || 'no followers'}` +
          (this.last.truncated ? ' · display limit reached' : ' · through walls');
      }
    } catch (error) {
      this.clear();
      this.last.error = String(error.message || error).slice(0, 240);
      if (this.status)
        this.status.textContent = `Navigation routes unavailable: ${this.last.error}`;
    }
    return this.observation();
  }

  drawAgent(agent, renderer, width, height) {
    const state = agent.state;
    if (!state || typeof agent.id !== 'string') throw new Error('Invalid navigation follower');
    const route = state.route?.waypoints || [];
    if (!Array.isArray(route)) throw new Error('Invalid route waypoints');
    const retained = route.slice(0, NAVIGATION_OVERLAY_LIMITS.waypoints);
    const truncated = route.length > retained.length;
    this.last.truncated ||= truncated;
    const projectedDestination = state.route?.goal?.projection?.point;
    const destination = agent.destination ?? state.route?.request?.goal;
    const goal = projectedDestination ?? destination;
    const points = [...retained, agent.position, goal];
    if (points.some((value) => value != null && !point(value)))
      throw new Error('Invalid navigation world point');
    // Missing endpoints remain missing; no guessed route or destination is drawn.
    const valid = points.map((value, index) => ({ value, index })).filter(({ value }) => value);
    const projected = JSON.parse(
      renderer.project_world_points(JSON.stringify(valid.map(({ value }) => value))),
    );
    if (!Array.isArray(projected) || projected.length !== valid.length)
      throw new Error('Invalid renderer point projection');
    const screen = new Map();
    projected.forEach((value, index) => {
      if (value === null) return;
      if (!Array.isArray(value) || value.length !== 3 || !value.every(Number.isFinite))
        throw new Error('Invalid projected navigation point');
      screen.set(valid[index].index, [value[0] * width, value[1] * height]);
    });
    const color = COLORS[state.status] || COLORS.following;
    let segments = 0;
    this.context.strokeStyle = color;
    this.context.beginPath();
    for (let index = 1; index < retained.length; index++) {
      const from = screen.get(index - 1),
        to = screen.get(index);
      if (!from || !to) continue;
      this.context.moveTo(...from);
      this.context.lineTo(...to);
      segments++;
    }
    this.context.stroke();
    this.marker(screen.get(retained.length), '#ffffff', 5);
    this.marker(screen.get(retained.length + 1), color, 7);
    if (Number.isInteger(state.waypoint) && state.waypoint >= 0 && state.waypoint < retained.length)
      this.marker(screen.get(state.waypoint), '#ffce73', 4);
    return {
      id: agent.id,
      status: state.status,
      reason: String(state.reason || '').slice(0, 240),
      waypoint: state.waypoint,
      planned_tick: state.planned_tick,
      replan_count: state.replan_count,
      blocked_ticks: state.blocked_ticks,
      route_points: route.length,
      displayed_points: retained.length,
      projected_segments: segments,
      truncated,
      position: agent.position,
      requested_destination: destination,
      projected_destination: projectedDestination,
      last_motion: state.last_motion,
    };
  }

  marker(position, color, radius) {
    if (!position) return;
    this.context.fillStyle = color;
    this.context.strokeStyle = '#12252e';
    this.context.lineWidth = 2;
    this.context.beginPath();
    this.context.arc(...position, radius, 0, Math.PI * 2);
    this.context.fill();
    this.context.stroke();
    this.context.lineWidth = 3;
  }
}
