import type { Page } from '@playwright/test';
import { contrast, toHex, type Rgb } from '../src/lib/ambient';

// Axe can leave offscreen text, one-digit totals and modal overlays for manual
// review. Measure text and background colors from the computed styles.
// Never infer a background from a gradient, blend mode or a missing target.
export async function reportContrast(page: Page, selectors: string[]) {
  if (!selectors.length) return [];
  const samples = await page.evaluate(targets => {
    type RGBA = [number, number, number, number];
    const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true })!;
    const parse = (css: string): RGBA => {
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = css;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b, alpha] = ctx.getImageData(0, 0, 1, 1).data;
      return [r, g, b, alpha / 255];
    };
    const over = (top: RGBA, base: RGBA, opacity: number): RGBA => {
      const rest = (1 - top[3]) * base[3], alpha = top[3] + rest;
      if (!alpha) return [0, 0, 0, 0];
      const channel = (i: number) => (top[i] * top[3] + base[i] * rest) / alpha;
      return [channel(0), channel(1), channel(2), opacity * alpha];
    };
    return targets.map(selector => {
      const matches = document.querySelectorAll(selector);
      if (matches.length !== 1) return { selector, reason: 'No unique target' };
      const el = matches[0];
      const text = getComputedStyle(el);
      let fg = parse(text.webkitTextFillColor || text.color);
      let bg: RGBA = [0, 0, 0, 0];
      for (let parent: Element | null = el; parent; parent = parent.parentElement) {
        const css = getComputedStyle(parent);
        if ((bg[3] < 1 && css.backgroundImage !== 'none') || css.mixBlendMode !== 'normal' || css.filter !== 'none') {
          return { selector, reason: 'Non-solid background or graphical effect' };
        }
        const color = parse(css.backgroundColor);
        const opacity = Number(css.opacity);
        fg = over(fg, color, opacity);
        bg = over(bg, color, opacity);
      }
      if (bg[3] < 1) return { selector, reason: 'Background is translucent' };
      return { selector, fg: fg.slice(0, 3) as Rgb, bg: bg.slice(0, 3) as Rgb,
        decorative: !!el.closest('[aria-hidden="true"]'), fontSize: text.fontSize };
    });
  }, selectors);
  return samples.map(sample => {
    if (!sample.fg || !sample.bg) return sample;
    const { fg, bg, ...detail } = sample;
    return { ...detail, foreground: toHex(fg), background: toHex(bg), ratio: contrast(fg, bg) };
  });
}
