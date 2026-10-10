// Real FontFace/DOM paint check; generated fixture only, no game startup or writes.
import init, { initialize, WasmSimulation } from '/pkg/engine_web.js';
import { GameHostUi, prepareMeasuredUiFonts } from '/game-host-ui.js';

const layer = document.querySelector('#layer');
const result = document.querySelector('#result');
const controls = document.querySelector('#controls');
const uuid = (number) => `92000000-0000-4000-8000-${String(number).padStart(12, '0')}`;
const root = uuid(1);
const entities = {};
function element(number, ui, layout, text) {
  entities[uuid(number)] = {
    label: `UI diagnostic ${number}`,
    parent: null,
    components: {
      'engine.ui@1': {
        kind: 'text',
        rect: [0, 0, 100, 24],
        font_size: 20,
        color: [0.9, 0.94, 1, 1],
        background: [0, 0, 0, 0],
        ...ui,
      },
      'engine.ui_layout@1': layout,
      ...(text ? { 'engine.ui_text@1': text } : {}),
    },
  };
}
element(
  1,
  { kind: 'panel', rect: [4, 4, 600, 300], background: [0.12, 0.18, 0.24, 1] },
  {
    direction: 'grid',
    columns: [1, 2],
    gap: 14,
    padding: [12, 12, 12, 12],
    width: { kind: 'percent', value: 98 },
    height: { kind: 'px', value: 300 },
    overflow: 'scroll',
    align: 'stretch',
  },
);
element(
  2,
  { text: 'Measured widths: WWW and iii. Wrapping follows the real font.\nCafé Ω Москва.' },
  { parent: root, height: { kind: 'auto', value: 0 } },
  { letter_spacing: 0.375 },
);
element(
  3,
  {},
  { parent: root, height: { kind: 'auto', value: 0 } },
  {
    spans: [
      { text: '<b>Literal text</b> ', bold: true, color: [0.3, 0.8, 1, 1] },
      {
        text: 'Italic and underline wrap with different font sizes. ',
        italic: true,
        underline: true,
        font_size: 24,
      },
      { text: 'Bold italic AV fi', bold: true, italic: true, font_size: 32 },
    ],
  },
);
element(
  4,
  { text: 'First line\nSecond line\nThird line\nFourth line' },
  { parent: root, height: { kind: 'auto', value: 0 } },
  { max_lines: 2 },
);
element(
  5,
  { text: 'Padding, clipping and scroll are resolved by Rust. '.repeat(8) },
  { parent: root, height: { kind: 'auto', value: 0 }, padding: [4, 4, 4, 4] },
  {},
);
const scene = { schema_version: 1, id: uuid(999), label: 'Measured UI fixture', entities };

try {
  await init();
  initialize();
  const simulation = WasmSimulation.editor(JSON.stringify(scene), 17);
  const before = simulation.state_json();
  await prepareMeasuredUiFonts(simulation);
  const host = new GameHostUi(layer, {
    pulse() {},
    unlock() {},
    onError(error) {
      result.textContent = String(error);
    },
  });
  function render(width, scroll) {
    layer.style.width = `${width}px`;
    host.scroll = { [root]: [0, scroll] };
    host.render(JSON.parse(simulation.scene_json()), simulation);
    const report = host.state();
    const metrics = [];
    let skippedHiddenFragments = 0;
    const unexpectedlyPainted = [];
    for (const [id, resolved] of Object.entries(report.elements)) {
      if (!resolved.text) continue;
      const children = [...host.nodes.get(id).children];
      resolved.text.fragments.forEach((fragment, index) => {
        const range = document.createRange();
        range.selectNodeContents(children[index]);
        const bounds = range.getBoundingClientRect();
        if (!resolved.visible) {
          skippedHiddenFragments++;
          if (bounds.width !== 0 || bounds.height !== 0)
            unexpectedlyPainted.push({ entity: id, text: fragment.text, bounds: bounds.toJSON() });
          return;
        }
        const paintedWidth = bounds.width;
        metrics.push({
          entity: id,
          text: fragment.text,
          expected: fragment.size[0],
          painted: paintedWidth,
          error: Math.abs(fragment.size[0] - paintedWidth),
        });
      });
    }
    const unchanged = simulation.state_json() === before;
    const maximumError = Math.max(0, ...metrics.map((metric) => metric.error));
    result.textContent = JSON.stringify(
      {
        passed: unchanged && maximumError <= 0.1 && unexpectedlyPainted.length === 0,
        unchanged_state: unchanged,
        viewport: report.viewport,
        loaded_fonts: [...document.fonts].map((face) => ({
          family: face.family,
          style: face.style,
          status: face.status,
        })),
        painted_fragments: metrics.length,
        skipped_hidden_fragments: skippedHiddenFragments,
        unexpectedly_painted: unexpectedlyPainted,
        maximum_advance_error_css_px: maximumError,
        paint_tolerance_css_px: 0.1,
        elements: Object.fromEntries(
          Object.entries(report.elements).map(([id, value]) => [
            id,
            {
              rect: value.rect,
              scroll: value.scroll,
              scroll_max: value.scroll_max,
              lines: value.text?.line_count,
              truncated: value.text?.truncated,
            },
          ]),
        ),
        mismatches: metrics.filter((metric) => metric.error > 0.1),
      },
      null,
      2,
    );
  }
  for (const [name, width, scroll] of [
    ['Wide', 640, 0],
    ['Narrow', 320, 0],
    ['Narrow scrolled', 320, 10000],
  ]) {
    const button = document.createElement('button');
    button.textContent = name;
    button.addEventListener('click', () => render(width, scroll));
    controls.append(button);
  }
  render(640, 0);
} catch (error) {
  result.textContent = String(error);
  console.error(error);
}
