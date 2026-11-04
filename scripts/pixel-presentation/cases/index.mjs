// The browser case registry: one import line and one spread line per package. Names
// are `<module>/<case>`, matching crates/engine_render/examples/pixel_presentation/cases.
import { cases as fit } from './fit.mjs';
import { cases as outline } from './outline.mjs';
import { cases as palette } from './palette.mjs';
import { cases as pixelSprites } from './pixel_sprites.mjs';
import { cases as snap } from './snap.mjs';
import { cases as stability } from './stability.mjs';
import { cases as toon } from './toon.mjs';

export const cases = {
  ...fit,
  ...outline,
  ...palette,
  ...pixelSprites,
  ...snap,
  ...stability,
  ...toon,
};
