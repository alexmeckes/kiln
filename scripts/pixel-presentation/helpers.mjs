// Assertion helpers shared by the browser cases. They mirror
// crates/engine_render/examples/pixel_presentation/images.rs; keep the two in step.
// An image is { width, height, data } with data the RGBA bytes of getImageData.
export const assertion = (name, passed, detail = '') => ({
  name,
  passed: Boolean(passed),
  detail: String(detail),
});
// A helper's { ok, detail } becomes an assertion.
export const fromResult = (name, result) => assertion(name, result.ok, result.detail);

export const rgb = (image, x, y) => {
  const at = (y * image.width + x) * 4;
  return [image.data[at], image.data[at + 1], image.data[at + 2]];
};
const same = (a, b) => a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
export const pack = ([r, g, b]) => (r << 16) | (g << 8) | b;

// Every k×k block aligned at `origin` (the surface pixel of the visible image's top
// left corner) is one colour; blocks cut by the surface edge and the bars count too.
export function blocksUniform(image, origin, k) {
  const corner = (pixel, offset) => Math.max(0, offset + Math.floor((pixel - offset) / k) * k);
  for (let y = 0; y < image.height; y++) {
    const referenceY = corner(y, origin[1]);
    for (let x = 0; x < image.width; x++) {
      const referenceX = corner(x, origin[0]);
      const colour = rgb(image, x, y);
      const reference = rgb(image, referenceX, referenceY);
      if (!same(colour, reference))
        return {
          ok: false,
          detail: `pixel (${x}, ${y}) is [${colour}] but its block starts at (${referenceX}, ${referenceY}) with [${reference}]`,
        };
    }
  }
  const blocks = (extent, offset) =>
    Math.floor((extent - 1 - offset) / k) - Math.floor(-offset / k) + 1;
  return {
    ok: true,
    detail: `${blocks(image.width, origin[0]) * blocks(image.height, origin[1])} blocks`,
  };
}

// Every pixel of rect [x, y, w, h] is exactly `colour`.
export function barsEqual(image, rect, colour) {
  if (rect[0] + rect[2] > image.width || rect[1] + rect[3] > image.height)
    return { ok: false, detail: `rect [${rect}] leaves the ${image.width}x${image.height} image` };
  for (let y = rect[1]; y < rect[1] + rect[3]; y++)
    for (let x = rect[0]; x < rect[0] + rect[2]; x++)
      if (!same(rgb(image, x, y), colour))
        return {
          ok: false,
          detail: `pixel (${x}, ${y}) is [${rgb(image, x, y)}], expected [${colour}]`,
        };
  return { ok: true, detail: `[${rect}]` };
}

// Every pixel of rect satisfies `test`.
export function regionIs(image, rect, test) {
  for (let y = rect[1]; y < rect[1] + rect[3]; y++)
    for (let x = rect[0]; x < rect[0] + rect[2]; x++)
      if (!test(rgb(image, x, y)))
        return { ok: false, detail: `pixel (${x}, ${y}) is [${rgb(image, x, y)}]` };
  return { ok: true, detail: `[${rect}]` };
}

// The distinct colours of an image (or of `crop(image, rect)`) as packed 24-bit values.
export function colourSet(image) {
  const colours = new Set();
  let previous = -1;
  for (let y = 0; y < image.height; y++)
    for (let x = 0; x < image.width; x++) {
      const colour = pack(rgb(image, x, y));
      if (colour !== previous) {
        colours.add(colour);
        previous = colour;
      }
    }
  return colours;
}

export function crop(image, [x0, y0, width, height]) {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let y = 0; y < height; y++) {
    const start = ((y0 + y) * image.width + x0) * 4;
    data.set(image.data.subarray(start, start + width * 4), y * width * 4);
  }
  return { width, height, data };
}

// The equal mix of two sRGB colours, blended in linear light (linear = true) or on the
// encoded bytes. A translucent view over the surface must match the first.
const decode = (byte) => {
  const c = byte / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
};
const encode = (value) => {
  const c = Math.min(Math.max(value, 0), 1);
  return Math.round((c <= 0.0031308 ? c * 12.92 : 1.055 * c ** (1 / 2.4) - 0.055) * 255);
};
export const mixRgb = (a, b, linear) =>
  a.map((value, i) =>
    linear ? encode((decode(value) + decode(b[i])) / 2) : Math.floor((value + b[i] + 1) / 2),
  );
// The largest channel difference between two colours.
export const maxDelta = (a, b) => Math.max(...a.map((value, i) => Math.abs(value - b[i])));

export const sameBytes = (a, b) =>
  a.width === b.width && a.height === b.height && a.data.every((value, i) => value === b.data[i]);

// The integer translation [dx, dy] within ±8 pixels that turns `a` into `b`
// (b(x + dx, y + dy) == a(x, y) over the overlap), smallest first, or null.
export function shiftBetween(a, b) {
  if (a.width !== b.width || a.height !== b.height) return null;
  const shifts = [];
  for (let dy = -8; dy <= 8; dy++) for (let dx = -8; dx <= 8; dx++) shifts.push([dx, dy]);
  shifts.sort(
    (p, q) =>
      Math.abs(p[0]) + Math.abs(p[1]) - Math.abs(q[0]) - Math.abs(q[1]) ||
      p[1] - q[1] ||
      p[0] - q[0],
  );
  const { width: w, height: h } = a;
  return (
    shifts.find(([dx, dy]) => {
      const [x0, x1, y0, y1] = [
        Math.max(0, -dx),
        Math.min(w, w - dx),
        Math.max(0, -dy),
        Math.min(h, h - dy),
      ];
      if ((x1 - x0) * 2 <= w || (y1 - y0) * 2 <= h) return false;
      for (let y = y0; y < y1; y++)
        for (let x = x0; x < x1; x++) if (!same(rgb(a, x, y), rgb(b, x + dx, y + dy))) return false;
      return true;
    }) ?? null
  );
}

// Values from the native receipt compare by value; numbers within 1e-9.
export function matches(actual, expected) {
  if (typeof expected === 'number')
    return typeof actual === 'number' && Math.abs(actual - expected) <= 1e-9;
  if (Array.isArray(expected))
    return (
      Array.isArray(actual) &&
      actual.length === expected.length &&
      expected.every((v, i) => matches(actual[i], v))
    );
  return actual === expected;
}
