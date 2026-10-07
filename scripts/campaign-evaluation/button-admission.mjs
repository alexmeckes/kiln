// Shared by actual Studio controls and the prelaunch DOM negative controls.
import assert from 'node:assert/strict';

// Self-contained because Playwright executes this function in the page.
export function measureButton(node) {
  const rect = node.getBoundingClientRect();
  const canvas = document.querySelector('#canvas').getBoundingClientRect();
  const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
  return {
    rect: { x: rect.x, y: rect.y, width: rect.width, height: rect.height },
    in_viewport:
      rect.left >= 0 && rect.top >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight,
    in_canvas:
      rect.left >= canvas.left &&
      rect.top >= canvas.top &&
      rect.right <= canvas.right &&
      rect.bottom <= canvas.bottom,
    receives_pointer: hit === node || node.contains(hit),
    disabled: node.disabled,
  };
}

export function assertButtonGeometry(count, visible, geometry) {
  assert.equal(count, 1, 'Require exactly one authored control');
  assert.equal(visible, true, 'Control must already be visible');
  assert(
    geometry.rect.width >= 44 &&
      geometry.rect.height >= 32 &&
      geometry.in_viewport &&
      geometry.in_canvas &&
      geometry.receives_pointer,
    'Control must already be at least44×32, inside the canvas and hit-testable without auto-scroll: ' +
      JSON.stringify(geometry),
  );
  return geometry;
}
