// Exercise the shipped controller with lost replies and unavailable tab storage.
import assert from 'node:assert/strict';
import { mountDebugger } from '../web/debug-panel.js';

const elements = new Map();
const button = (operation) => ({
  dataset: { debug: operation },
  addEventListener(_event, handler) {
    this.click = handler;
  },
});
const buttons = ['start', 'step', 'retry'].map(button);
globalThis.document = {
  getElementById(id) {
    if (!elements.has(id)) elements.set(id, { value: '', textContent: '' });
    return elements.get(id);
  },
  querySelectorAll: () => buttons,
};
globalThis.sessionStorage = {
  setItem() {
    throw new Error('Storage denied');
  },
};
const errors = [];
const requests = [];
let loseReply = true;
let rejectMalformedRequest = false;
mountDebugger({
  projectId: () => 'fixture',
  scenePath: () => 'scenes/main.scene.json',
  onError: (error) => errors.push(error.message),
  preview: () => {},
  api: async (_path, request) => {
    requests.push(structuredClone(request));
    if (loseReply) {
      loseReply = false;
      throw new Error('Connection lost after admission');
    }
    if (rejectMalformedRequest) {
      rejectMalformedRequest = false;
      throw Object.assign(new Error('Malformed debugger request'), { code: 'invalid_request' });
    }
    return {
      identity: { session_id: 'fixture-session', generation: 0, tick: 0 },
      status: 'paused',
      control_token: 'fixture-controller',
    };
  },
});
await buttons[0].click();
assert.equal(requests.length, 1, 'Storage failure must not prevent the request');
await buttons[0].click();
assert.equal(requests.length, 1, 'An uncertain start must block a second experiment');
await buttons[2].click();
assert.deepEqual(requests[1], requests[0], 'Retry must retain the exact admitted start');
document.getElementById('debug-ticks').value = '1';
document.getElementById('debug-actions').value = '[]';
document.getElementById('debug-assertions').value = '[]';
await buttons[1].click();
assert.equal(requests[2].operation, 'step');
assert.equal(requests[2].control.token, 'fixture-controller');
assert.equal(requests[2].control.expected_tick, 0);
rejectMalformedRequest = true;
document.getElementById('debug-actions').value = '[{"invalid_field": true}]';
await buttons[1].click();
assert.equal(requests.length, 4);
document.getElementById('debug-actions').value = '[]';
await buttons[1].click();
assert.equal(requests.length, 5, 'A known schema rejection must allow a corrected request');
assert.notEqual(requests[4].control.request_id, requests[3].control.request_id);
assert.equal(errors.filter((message) => message.includes('storage is unavailable')).length, 1);
console.log('Debugger preserves uncertain retries and permits corrections after schema rejection');
