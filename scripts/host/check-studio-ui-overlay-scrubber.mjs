// Pure host verification for Wave 18 Studio WYSIWYG UI Bounds Overlay & Animation Clip Timeline Scrubber.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  UI_COMPONENT,
  UI_NODE_COMPONENT,
  UI_ANCHORS,
  UI_OVERLAY_LIMITS,
  UiBoundsOverlay,
  getUiComponentEntry,
  normalizeUiAnchor,
  resolveUiRect,
  screenDeltaToAuthoredDelta,
  collectUiOverlayBoxes,
  hitTestUiBoxes,
  buildUiNudgeOperation,
} from '../../web/ui-overlay.js';
import {
  TIMELINE_DEFAULT_FPS,
  SpritesPanel,
  extractClipTimeline,
  sampleTimelineAtTick,
  stepTimelineFrame,
  formatTimelineReadout,
} from '../../web/sprites-panel.js';

// 1. UI Bounds & Anchor resolution (all 9 UiAnchor variants + fit_viewport).
assert.equal(UI_ANCHORS.length, 9);
assert.equal(normalizeUiAnchor('bottom_right'), 'bottom_right');
assert.equal(normalizeUiAnchor('invalid_anchor'), 'top_left');

const viewport = [800, 600];
const expectedByAnchor = {
  top_left: [10, 20],
  top_center: [360, 20],
  top_right: [690, 20],
  center_left: [10, 295],
  center: [360, 295],
  center_right: [690, 295],
  bottom_left: [10, 530],
  bottom_center: [360, 530],
  bottom_right: [690, 530],
};
for (const [anchor, [expectedLeft, expectedTop]] of Object.entries(expectedByAnchor)) {
  const resolved = resolveUiRect({ rect: [10, 20, 100, 50], anchor }, viewport);
  assert.equal(resolved.left, expectedLeft, `anchor ${anchor} left`);
  assert.equal(resolved.top, expectedTop, `anchor ${anchor} top`);
  assert.equal(resolved.width, 100);
  assert.equal(resolved.height, 50);
}

const clampedFitCenter = resolveUiRect(
  { rect: [-40, 280, 120, 40], anchor: 'center_left', fit_viewport: true },
  [400, 300],
);
assert.equal(clampedFitCenter.left, 0);
assert.equal(clampedFitCenter.top, 260);
assert.equal(clampedFitCenter.height, 40);

// Large positive top_left y margin shrinks height to 1px and clamps top to vh-1 (matching Rust ui.rs).
const clampedFitShrunk = resolveUiRect(
  { rect: [-40, 900, 120, 40], anchor: 'top_left', fit_viewport: true },
  [400, 300],
);
assert.equal(clampedFitShrunk.left, 0);
assert.equal(clampedFitShrunk.height, 1);
assert.equal(clampedFitShrunk.top, 299);

// 2. Scene collection, engine.ui@1 + engine.ui_node@1 compatibility, z-sorting, and hit testing.
const uiScene = {
  id: 'scene-ui-test',
  entities: {
    'ui-bg': {
      label: 'HUD Panel',
      components: {
        [UI_COMPONENT]: {
          kind: 'panel',
          rect: [10, 10, 300, 80],
          anchor: 'top_left',
          z_index: 1,
          visible: true,
        },
      },
    },
    'ui-btn': {
      label: 'Action Button',
      components: {
        [UI_COMPONENT]: {
          kind: 'button',
          rect: [20, 20, 120, 40],
          anchor: 'top_right',
          z_index: 5,
          visible: true,
        },
      },
    },
    'ui-legacy-node': {
      label: 'Custom Node',
      components: {
        [UI_NODE_COMPONENT]: {
          kind: 'text',
          rect: [16, 16, 140, 30],
          anchor: 'bottom_right',
          z_index: 10,
          visible: true,
        },
      },
    },
    'ui-hidden': {
      label: 'Hidden Modal',
      components: {
        [UI_COMPONENT]: {
          kind: 'panel',
          rect: [10, 10, 300, 80],
          anchor: 'top_left',
          z_index: 99,
          visible: false,
        },
      },
    },
    'non-ui': {
      label: 'Sprite Only',
      components: { 'engine.sprite@1': { texture: 'a'.repeat(64) } },
    },
  },
};

assert.equal(getUiComponentEntry(uiScene.entities['ui-bg']).component, UI_COMPONENT);
assert.equal(getUiComponentEntry(uiScene.entities['ui-legacy-node']).component, UI_NODE_COMPONENT);
assert.equal(getUiComponentEntry(uiScene.entities['non-ui']), null);

const collected = collectUiOverlayBoxes(uiScene, viewport);
assert.equal(collected.truncated, false);
assert.deepEqual(
  collected.boxes.map((b) => b.entityId),
  ['ui-bg', 'ui-btn', 'ui-legacy-node', 'ui-hidden'],
  'Boxes sort ascending by z_index',
);

// Hidden modal sits on top of ui-bg, so visible-only hit testing selects ui-bg, while includeHidden selects ui-hidden.
assert.equal(hitTestUiBoxes(collected.boxes, [50, 40])?.entityId, 'ui-bg');
assert.equal(
  hitTestUiBoxes(collected.boxes, [50, 40], { includeHidden: true })?.entityId,
  'ui-hidden',
);
assert.equal(hitTestUiBoxes(collected.boxes, [700, 35])?.entityId, 'ui-btn');
assert.equal(hitTestUiBoxes(collected.boxes, [700, 565])?.entityId, 'ui-legacy-node');
assert.equal(hitTestUiBoxes(collected.boxes, [400, 300]), null);

// Bounded node cap test (UI_OVERLAY_LIMITS.nodes = 128).
const hugeScene = { entities: {} };
for (let i = 0; i < UI_OVERLAY_LIMITS.nodes + 10; i++) {
  hugeScene.entities[`e-${String(i).padStart(3, '0')}`] = {
    label: `Node ${i}`,
    components: { [UI_COMPONENT]: { rect: [0, 0, 20, 20] } },
  };
}
const capped = collectUiOverlayBoxes(hugeScene, viewport);
assert.equal(capped.boxes.length, UI_OVERLAY_LIMITS.nodes);
assert.equal(capped.truncated, true);

// 3. Screen-space drag/nudge delta conversion & guarded component.set operation building.
assert.deepEqual(screenDeltaToAuthoredDelta('top_left', 10, 5), [10, 5]);
assert.deepEqual(screenDeltaToAuthoredDelta('top_right', 10, 5), [-10, 5]);
assert.deepEqual(screenDeltaToAuthoredDelta('bottom_left', 10, 5), [10, -5]);
assert.deepEqual(screenDeltaToAuthoredDelta('bottom_right', 10, 5), [-10, -5]);

const nudgeBtn = buildUiNudgeOperation(uiScene, 'ui-btn', 8, -4, { space: 'screen' });
assert.equal(nudgeBtn.component, UI_COMPONENT);
assert.deepEqual(nudgeBtn.delta, [-8, -4]);
assert.deepEqual(nudgeBtn.nextRect, [12, 16, 120, 40]);
assert.deepEqual(nudgeBtn.operation, {
  op: 'component.set',
  entity_id: 'ui-btn',
  component: UI_COMPONENT,
  pointer: '/rect',
  expected: [20, 20, 120, 40],
  value: [12, 16, 120, 40],
});

const nudgeLegacy = buildUiNudgeOperation(uiScene, 'ui-legacy-node', -6, 6, { space: 'screen' });
assert.equal(nudgeLegacy.component, UI_NODE_COMPONENT);
assert.deepEqual(nudgeLegacy.nextRect, [22, 10, 140, 30]);

assert.equal(buildUiNudgeOperation(uiScene, 'ui-bg', 0, 0), null, 'Zero delta returns null');
assert.throws(() => buildUiNudgeOperation(uiScene, 'non-ui', 5, 5), /does not have engine\.ui@1/);

// 4. UiBoundsOverlay canvas lifecycle.
const drawCalls = [];
const mockCanvas = {
  width: 800,
  height: 600,
  clientWidth: 800,
  clientHeight: 600,
  hidden: true,
  getContext: () => ({
    setTransform() {},
    clearRect() {},
    save() {},
    restore() {},
    setLineDash() {},
    fillRect(...args) {
      drawCalls.push(['fillRect', ...args]);
    },
    strokeRect(...args) {
      drawCalls.push(['strokeRect', ...args]);
    },
    beginPath() {},
    moveTo() {},
    lineTo() {},
    arc() {},
    fill() {},
    stroke() {},
    measureText: (t) => ({ width: t.length * 6 }),
    fillText() {},
  }),
};
const mockStatus = { hidden: true, textContent: '' };
const overlay = new UiBoundsOverlay(mockCanvas, mockStatus);
assert.equal(overlay.enabled, false);
assert.equal(mockCanvas.hidden, true);
assert.equal(overlay.setEnabled(true), true);
overlay.setDragPreview({ entityId: 'ui-btn', dx: 12, dy: -6 });
const obs = overlay.render(uiScene, 'ui-btn');
assert.equal(obs.enabled, true);
assert.equal(obs.count, 4);
assert.equal(obs.selected, 'ui-btn');
assert.equal(mockCanvas.hidden, false);
assert(drawCalls.length >= 8, 'Overlay draws boxes and badges onto 2D canvas');
assert(mockStatus.textContent.includes('Action Button'));
assert(mockStatus.textContent.includes('drag (12, -6)'));
assert.equal(overlay.hitTest(700, 35)?.entityId, 'ui-btn');
overlay.setEnabled(false);
assert.equal(mockCanvas.hidden, true);
assert.equal(overlay.hitTest(700, 35), null);

// 5. Animation Clip Timeline Scrubber pure math (sprite clips & keyframe clips).
assert.equal(TIMELINE_DEFAULT_FPS, 60);
const spriteCandidate = {
  frames: {
    run_0: { uv_rect: [0, 0, 0.5, 1], pivot: [0.5, 0.5] },
    run_1: { uv_rect: [0.5, 0, 1, 1], pivot: [0.5, 0.5] },
  },
  clips: {
    run: {
      frames: [
        { frame: 'run_0', duration_ticks: 10 },
        { frame: 'run_1', duration_ticks: 20 },
      ],
      looped: true,
      markers: [{ tick: 15, name: 'footstep' }],
    },
    slash: {
      frames: [
        { frame: 'run_0', duration_ticks: 6 },
        { frame: 'run_1', duration_ticks: 6 },
      ],
      looped: false,
      markers: [{ tick: 6, name: 'hit_window' }],
    },
  },
  initial_clip: 'run',
  autoplay: true,
};

const runTimeline = extractClipTimeline(spriteCandidate, 'run');
assert.equal(runTimeline.clip, 'run');
assert.equal(runTimeline.durationTicks, 30);
assert.equal(runTimeline.looped, true);
assert.equal(runTimeline.segments.length, 2);
assert.equal(runTimeline.markers.length, 3);
assert.deepEqual(
  runTimeline.markers.map((m) => [m.tick, m.kind, m.label]),
  [
    [0, 'frame', 'run_0'],
    [10, 'frame', 'run_1'],
    [15, 'marker', 'footstep'],
  ],
);

const s0 = sampleTimelineAtTick(runTimeline, 0);
assert.equal(s0.frameName, 'run_0');
assert.equal(s0.frameIndex, 0);
assert.equal(s0.progress, 0);

const s15 = sampleTimelineAtTick(runTimeline, 15);
assert.equal(s15.frameName, 'run_1');
assert.equal(s15.frameIndex, 1);
assert.equal(s15.seconds, 0.25);
assert.equal(s15.activeMarkers.length, 1);
assert.equal(s15.activeMarkers[0].label, 'footstep');
assert(formatTimelineReadout(s15).includes('t=15 / 30 (0.25s) · frame 2/2 [run_1] · ★ footstep'));

// Looped clip wraps ticks >= duration.
const sWrap = sampleTimelineAtTick(runTimeline, 35);
assert.equal(sWrap.tick, 5);
assert.equal(sWrap.frameName, 'run_0');

// Non-looped clip clamps ticks >= duration.
const slashTimeline = extractClipTimeline(spriteCandidate, 'slash');
const sClamp = sampleTimelineAtTick(slashTimeline, 99);
assert.equal(sClamp.tick, 12);
assert.equal(sClamp.frameName, 'run_1');

// Frame stepping (-1 / +1) respects looped wrap and non-looped clamp.
assert.equal(stepTimelineFrame(runTimeline, 0, 1), 10);
assert.equal(stepTimelineFrame(runTimeline, 15, 1), 0, 'Looped +1 frame wraps to first frame');
assert.equal(stepTimelineFrame(runTimeline, 0, -1), 10, 'Looped -1 frame wraps to last frame');
assert.equal(stepTimelineFrame(slashTimeline, 0, -1), 0, 'Non-looped -1 frame clamps at start');
assert.equal(stepTimelineFrame(slashTimeline, 6, 1), 6, 'Non-looped +1 frame clamps at last frame');

// Keyframe AnimationClip extraction (`engine.animation@1`).
const keyframeClip = {
  duration_ticks: 60,
  looped: false,
  tracks: [
    { property: 'translation', keys: [{ tick: 0 }, { tick: 20 }, { tick: 60 }] },
    { property: 'scale', keys: [{ tick: 0 }, { tick: 40 }] },
  ],
  markers: [{ tick: 30, name: 'apex' }],
};
const kfTimeline = extractClipTimeline(keyframeClip, 'jump');
assert.equal(kfTimeline.durationTicks, 60);
assert.equal(kfTimeline.segments.length, 4);
assert.equal(
  kfTimeline.markers.some((m) => m.kind === 'marker' && m.label === 'apex' && m.tick === 30),
  true,
);
assert.equal(
  formatTimelineReadout(sampleTimelineAtTick(extractClipTimeline(null), 0)),
  't=0 / 0 (0.00s) · no clip',
);

// 6. Interactive SpritesPanel timeline controls wiring.
function mockControl(name) {
  const listeners = new Map();
  return {
    dataset: { sprite: name },
    value: name === 'ticks' ? '0' : '',
    textContent: '',
    disabled: false,
    style: {},
    className: '',
    title: '',
    children: [],
    attributes: new Map(),
    addEventListener(type, fn) {
      listeners.set(type, fn);
    },
    emit(type) {
      listeners.get(type)?.();
    },
    setAttribute(k, v) {
      this.attributes.set(k, v);
    },
    append(...kids) {
      this.children.push(...kids);
    },
    replaceChildren(...kids) {
      this.children = kids;
      if (kids.length && 'value' in kids[0]) this.value = kids[0].value;
    },
    getContext: () => ({
      clearRect() {},
      drawImage() {},
      strokeRect() {},
    }),
  };
}

const spriteControlNames = [
  'refresh',
  'entity',
  'candidate',
  'clip',
  'ticks',
  'frame',
  'preview',
  'step',
  'restart',
  'apply',
  'canvas',
  'atlas',
  'status',
  'timelinePlay',
  'timelinePrev',
  'timelineNext',
  'timelineScrubber',
  'timelineMarkers',
  'timelineReadout',
];
const controls = Object.fromEntries(spriteControlNames.map((n) => [n, mockControl(n)]));
const root = {
  querySelectorAll: () => Object.values(controls),
  ownerDocument: { createElement: (tag) => mockControl(tag) },
};
const panel = new SpritesPanel({
  root,
  api: async () => ({}),
  context: () => ({ connected: false }),
  createRenderer: async () => ({}),
  createSimulation: () => ({ free() {} }),
  publish: async () => {},
  onError: (err) => {
    throw err;
  },
});

controls.candidate.value = JSON.stringify(spriteCandidate, null, 2);
controls.candidate.emit('input');
assert.equal(controls.timelineScrubber.max, '30');
assert.equal(controls.timelineScrubber.disabled, false);
assert.equal(controls.timelineMarkers.children.length, 3);
assert(controls.timelineReadout.textContent.includes('run_0'));

// Step forward (+1 frame) jumps from tick 0 -> tick 10 (run_1) and syncs atlas frame!
controls.timelineNext.emit('click');
assert.equal(Number(controls.ticks.value), 10);
assert.equal(controls.frame.value, 'run_1');
assert(controls.timelineReadout.textContent.includes('frame 2/2 [run_1]'));

// Clicking the authored marker jumps straight to tick 15 ('footstep').
const footstepBtn = controls.timelineMarkers.children.find((btn) => btn.title.includes('footstep'));
assert(footstepBtn, 'Authored marker button rendered on timeline track');
footstepBtn.emit('click');
assert.equal(Number(controls.ticks.value), 15);
assert(controls.timelineReadout.textContent.includes('★ footstep'));

// Scrubber range input seeks directly and updates observation().
controls.timelineScrubber.value = '4';
controls.timelineScrubber.emit('input');
assert.equal(Number(controls.ticks.value), 4);
assert.equal(controls.frame.value, 'run_0');

// Play/Pause toggles cleanly without leaking intervals.
controls.timelinePlay.emit('click');
assert.equal(panel.observation().timeline.playing, true);
assert.equal(controls.timelinePlay.attributes.get('aria-pressed'), 'true');
controls.timelinePlay.emit('click');
assert.equal(panel.observation().timeline.playing, false);
assert.equal(controls.timelinePlay.attributes.get('aria-pressed'), 'false');

// 7. Static wiring assertions across web/index.html, web/app.js, and web/style.css.
const indexHtml = readFileSync(new URL('../../web/index.html', import.meta.url), 'utf8');
for (const marker of [
  'id="ui-overlay-tool"',
  'id="ui-bounds-overlay"',
  'id="ui-overlay-status"',
  'data-sprite="timelinePlay"',
  'data-sprite="timelinePrev"',
  'data-sprite="timelineNext"',
  'data-sprite="timelineScrubber"',
  'data-sprite="timelineMarkers"',
  'data-sprite="timelineReadout"',
]) {
  assert(indexHtml.includes(marker), `web/index.html missing required control marker: ${marker}`);
}

const appJs = [
  readFileSync(new URL('../../web/app.js', import.meta.url), 'utf8'),
  readFileSync(new URL('../../web/app/viewport.js', import.meta.url), 'utf8'),
  readFileSync(new URL('../../web/app/loop.js', import.meta.url), 'utf8'),
].join('\n');
for (const marker of [
  "from './ui-overlay.js'",
  'new UiBoundsOverlay(',
  "event.code === 'KeyU'",
  'commitUiNudge(',
  'uiOverlay: () => uiBoundsOverlay.observation()',
]) {
  assert(appJs.includes(marker), `web/app.js missing required UI overlay hook: ${marker}`);
}

const styleCss = readFileSync(new URL('../../web/style.css', import.meta.url), 'utf8');
for (const marker of ['.ui-bounds-overlay', '.sprite-timeline-bar', '.timeline-marker']) {
  assert(styleCss.includes(marker), `web/style.css missing required style class: ${marker}`);
}

console.log(
  'Studio WYSIWYG UI Bounds Overlay (9 anchors, z-ordered hit test, guarded nudge) and Animation Clip Timeline Scrubber passed.',
);
