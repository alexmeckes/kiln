// Browser observations only. Logical player ownership and mapping live in Rust.
export class ControllerDevice {
  constructor(read = () => navigator.getGamepads?.() || []) {
    this.read = read;
    this.identities = new Map();
    this.signatures = new Map();
    this.connectionSerial = 0;
    this.blocked = new Set();
    this.effects = new Map();
    this.generation = 0;
    this.observations = new Map();
  }
  sample() {
    const pads = Array.from({ length: 8 }, () => ({ buttons: [], axes: [] }));
    const present = new Set();
    for (const pad of this.read()) {
      if (
        !pad ||
        pad.connected === false ||
        !Number.isInteger(pad.index) ||
        pad.index < 0 ||
        pad.index >= 8
      )
        continue;
      const index = pad.index;
      present.add(index);
      const identity = `${pad.id || ''}:${pad.mapping || ''}`;
      if (this.signatures.get(index) !== identity) {
        this.stop(index);
        this.blocked.add(index);
        this.signatures.set(index, identity);
        this.identities.set(index, `${identity}:${++this.connectionSerial}`);
      }
      this.observations.set(index, {
        slot: index,
        mapping: pad.mapping || '',
        supported: pad.mapping === 'standard',
        rumble: Boolean(pad.vibrationActuator?.playEffect),
        error: this.observations.get(index)?.error || null,
      });
      if (pad.mapping !== 'standard') continue;
      const buttons = Array.from(pad.buttons || [])
        .slice(0, 32)
        .map((b) => finite(b.value, 0, 1));
      const axes = Array.from(pad.axes || [])
        .slice(0, 16)
        .map((n) => finite(n, -1, 1));
      if (this.blocked.has(index)) {
        if (buttons.every((n) => n <= 0.01) && axes.every((n) => Math.abs(n) <= 0.1))
          this.blocked.delete(index);
        else continue;
      }
      pads[index] = { buttons, axes };
    }
    for (const index of this.identities.keys())
      if (!present.has(index)) {
        this.stop(index);
        this.identities.delete(index);
        this.signatures.delete(index);
        this.blocked.delete(index);
        this.observations.delete(index);
      }
    return pads;
  }
  disconnect(index) {
    this.stop(index);
    this.identities.delete(index);
    this.signatures.delete(index);
    this.observations.delete(index);
    this.blocked.add(index);
  }
  reset() {
    this.generation++;
    for (const pad of this.read())
      if (
        pad &&
        pad.connected !== false &&
        Number.isInteger(pad.index) &&
        pad.index >= 0 &&
        pad.index < 8
      )
        this.blocked.add(pad.index);
    for (const index of this.effects.keys()) this.stop(index);
  }
  stop(index) {
    const effect = this.effects.get(index)?.effect;
    this.effects.delete(index);
    try {
      Promise.resolve(effect?.reset?.()).catch((error) => this.reportError(index, error));
    } catch (error) {
      this.reportError(index, error);
    }
  }
  reportError(index, error) {
    const state = this.observations.get(index);
    if (state) state.error = String(error?.message || error).slice(0, 512);
  }
  // Consume validated, resolved device intent; never infer gameplay from completion.
  async rumble(index, { duration_ms, strong, weak }) {
    if (
      !Number.isInteger(index) ||
      index < 0 ||
      index >= 8 ||
      !Number.isFinite(duration_ms) ||
      duration_ms < 0 ||
      duration_ms > 5000 ||
      !Number.isFinite(strong) ||
      strong < 0 ||
      strong > 1 ||
      !Number.isFinite(weak) ||
      weak < 0 ||
      weak > 1
    )
      throw new Error('Invalid bounded controller rumble');
    const pad = Array.from(this.read()).find(
      (pad) => pad?.index === index && pad.connected !== false,
    );
    const effect = pad?.vibrationActuator;
    if (!effect?.playEffect) return false;
    this.stop(index);
    const request = { effect };
    this.effects.set(index, request);
    const generation = this.generation;
    try {
      await effect.playEffect('dual-rumble', {
        startDelay: 0,
        duration: duration_ms,
        strongMagnitude: strong,
        weakMagnitude: weak,
      });
      return generation === this.generation && this.effects.get(index) === request;
    } catch (error) {
      this.reportError(index, error);
      return false;
    }
  }
}
function finite(value, min, max) {
  return Number.isFinite(value) ? Math.max(min, Math.min(max, value)) : 0;
}
