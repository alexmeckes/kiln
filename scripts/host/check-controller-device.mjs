import assert from 'node:assert/strict';
import { ControllerDevice } from '../../web/controller-device.js';
let pads = [];
const device = new ControllerDevice(() => pads);
let stops = 0;
let effect;
const pad = (index, value = 0, id = 'pad') => ({
  index,
  id,
  connected: true,
  mapping: 'standard',
  buttons: [{ value }],
  axes: [0],
  vibrationActuator: {
    reset() {
      stops++;
    },
    playEffect(_, request) {
      effect = request;
      return Promise.resolve('complete');
    },
  },
});
pads = [pad(5), null, pad(2, 0)];
let sample = device.sample();
assert.equal(sample.length, 8);
assert.deepEqual(sample[0], { buttons: [], axes: [] });
pads[2].buttons[0].value = 0.8;
assert.equal(device.sample()[2].buttons[0], 0.8);
assert.deepEqual(sample[5].buttons, [0]);
pads[2].buttons[0].value = NaN;
assert.equal(device.sample()[2].buttons[0], 0);
assert.equal(await device.rumble(5, { duration_ms: 100, strong: 0.4, weak: 0.2 }), true);
assert.equal(effect.strongMagnitude, 0.4);
device.reset();
assert.equal(stops, 1);
pads = [pad(5, 1)];
assert.deepEqual(device.sample()[5].buttons, [], 'restore does not resurrect a held control');
pads = [pad(5, 0)];
device.sample();
pads = [pad(5, 1)];
assert.equal(device.sample()[5].buttons[0], 1, 'fresh press after neutral is admitted');
pads = [pad(5, 0)];
await device.rumble(5, { duration_ms: 100, strong: 1, weak: 0 });
pads = [];
device.sample();
assert.equal(stops, 2, 'disconnect stops output');
assert.equal(device.identities.size, 0);
await assert.rejects(() => device.rumble(5, { duration_ms: 5001, strong: 1, weak: 0 }));
await assert.rejects(() => device.rumble(9, { duration_ms: 1, strong: 1, weak: 0 }));
console.log(
  'Controller device: stable slots, finite observations, reset release barriers, bounded rumble and disconnect cancellation passed (controlled device observations).',
);

// A late completion from a preempted effect cannot acknowledge a newer request.
let finishFirst;
let calls = 0;
const sharedEffect = {
  reset() {},
  playEffect() {
    calls++;
    return calls === 1
      ? new Promise((resolve) => {
          finishFirst = resolve;
        })
      : Promise.resolve();
  },
};
pads = [{ ...pad(1), vibrationActuator: sharedEffect }];
device.sample();
const first = device.rumble(1, { duration_ms: 10, strong: 1, weak: 0 });
assert.equal(await device.rumble(1, { duration_ms: 10, strong: 0, weak: 1 }), true);
finishFirst();
assert.equal(await first, false);
const epoch = device.identities.get(1);
device.disconnect(1);
device.sample();
assert.notEqual(
  device.identities.get(1),
  epoch,
  'same-index same-id reconnect gets a new capability',
);
pads = [{ ...pad(4, 1), mapping: '' }];
assert.deepEqual(device.sample()[4].buttons, []);
assert.equal(device.observations.get(4).supported, false);
