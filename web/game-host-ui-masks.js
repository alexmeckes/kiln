// SVG supplies device clipping only. Shape admission and pointer observations
// remain in Rust. Definitions belong to this host and die with their DOM owners.
const NS = 'http://www.w3.org/2000/svg';
let sequence = 0;
export class UiMaskClips {
  constructor(layer) {
    this.layer = layer;
    this.entries = new Map();
  }
  clear() {
    for (const entry of this.entries.values()) entry.svg.remove();
    this.entries.clear();
  }
  prune() {
    for (const [node, entry] of this.entries) {
      if (node.parentNode !== this.layer) {
        entry.svg.remove();
        this.entries.delete(node);
      }
    }
  }
  clip(node, resolved) {
    this.entries.get(node)?.svg.remove();
    this.entries.delete(node);
    const [x, y, w, h] = resolved.rect;
    const [cx, cy, cw, ch] = resolved.clip;
    if (!resolved.clip_masks?.length)
      return `inset(${Math.max(0, cy - y)}px ${Math.max(0, x + w - cx - cw)}px ${Math.max(0, y + h - cy - ch)}px ${Math.max(0, cx - x)}px)`;
    const svg = document.createElementNS(NS, 'svg');
    svg.setAttribute('width', '0');
    svg.setAttribute('height', '0');
    svg.setAttribute('aria-hidden', 'true');
    Object.assign(svg.style, { position: 'absolute', pointerEvents: 'none' });
    const defs = document.createElementNS(NS, 'defs');
    svg.append(defs);
    let previous = null;
    const add = (tag, attributes) => {
      const id = `engine-ui-mask-${++sequence}`;
      const clip = document.createElementNS(NS, 'clipPath');
      clip.setAttribute('id', id);
      clip.setAttribute('clipPathUnits', 'userSpaceOnUse');
      const shape = document.createElementNS(NS, tag);
      for (const [key, value] of Object.entries(attributes)) shape.setAttribute(key, String(value));
      if (previous) shape.setAttribute('clip-path', `url(#${previous})`);
      clip.append(shape);
      defs.append(clip);
      previous = id;
    };
    add('rect', { x: cx - x, y: cy - y, width: cw, height: ch });
    for (const mask of resolved.clip_masks) {
      const [mx, my, mw, mh] = mask.rect;
      const shape = mask.shape;
      if (shape.kind === 'ellipse')
        add('ellipse', { cx: mx - x + mw / 2, cy: my - y + mh / 2, rx: mw / 2, ry: mh / 2 });
      else if (shape.kind === 'rounded_rect')
        add('rect', {
          x: mx - x,
          y: my - y,
          width: mw,
          height: mh,
          rx: Math.min(shape.radius, mw / 2, mh / 2),
        });
      else if (shape.kind === 'polygon')
        add('polygon', {
          points: shape.points
            .map(([px, py]) => `${mx - x + px * mw},${my - y + py * mh}`)
            .join(' '),
        });
      else throw new Error('Unsupported resolved UI mask');
    }
    this.layer.append(svg);
    this.entries.set(node, { svg });
    return `url(#${previous})`;
  }
}

// Opaque GPU views sit below DOM painting. Remove lower paint under them so a
// panel behind a portrait cannot hide it. Higher controls retain normal paint.
export function viewOcclusion(rect, views) {
  if (!views.length) return '';
  const [x, y, w, h] = rect;
  let definitions = '',
    holes = '',
    sequence = 0;
  for (const view of views) {
    let previous = '';
    const add = (shape) => {
      const id = `c${++sequence}`;
      const clipped = previous ? shape.replace(/\/>$/, ` clip-path="url(#${previous})"/>`) : shape;
      definitions += `<clipPath id="${id}" clipPathUnits="userSpaceOnUse">${clipped}</clipPath>`;
      previous = id;
    };
    const box = ([bx, by, bw, bh], extra = '') =>
      `<rect x="${bx - x}" y="${by - y}" width="${bw}" height="${bh}" ${extra}/>`;
    add(box(view.clip));
    for (const mask of view.clip_masks || []) {
      const [mx, my, mw, mh] = mask.rect;
      if (mask.shape.kind === 'ellipse')
        add(
          `<ellipse cx="${mx - x + mw / 2}" cy="${my - y + mh / 2}" rx="${mw / 2}" ry="${mh / 2}"/>`,
        );
      else if (mask.shape.kind === 'rounded_rect')
        add(box(mask.rect, `rx="${Math.min(mask.shape.radius, mw / 2, mh / 2)}"`));
      else
        add(
          `<polygon points="${mask.shape.points.map(([px, py]) => `${mx - x + px * mw},${my - y + py * mh}`).join(' ')}"/>`,
        );
    }
    holes += box(view.rect, `fill="black" clip-path="url(#${previous})"`);
  }
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}"><defs>${definitions}</defs><rect width="100%" height="100%" fill="white"/>${holes}</svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
}
