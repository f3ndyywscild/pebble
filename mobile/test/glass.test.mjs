import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { LOOKS, paint, reduce, toLook } from '../web/js/glass.js';

const css = readFileSync(new URL('../web/style.css', import.meta.url), 'utf8');
const [darkCss, lightCss] = [/:root \{([^}]+)\}/, /:root\[data-theme="light"\] \{([^}]+)\}/].map((rule) => rule.exec(css)[1]);

/** A color of style.css as numbers, with its opacity from 0 to 1. */
function color(rules, name) {
  const hex = new RegExp(`--${name}: #([0-9a-f]+);`).exec(rules)[1];
  const [r, g, b, a = 255] = hex.match(/../g).map((part) => parseInt(part, 16));
  return { rgb: [r, g, b], alpha: a / 255 };
}
const over = ({ rgb, alpha }, back) => rgb.map((c, i) => c * alpha + back[i] * (1 - alpha));
const luminance = (rgb) => rgb
  .map((c) => c / 255)
  .map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4))
  .reduce((sum, c, i) => sum + c * [0.2126, 0.7152, 0.0722][i], 0);
function contrast(a, b) {
  const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (high + 0.05) / (low + 0.05);
}

const cover = (at) => {
  const pixels = new Uint8ClampedArray(24 * 24 * 4);
  for (let i = 0; i < 24 * 24; i++) pixels.set([...at(i % 24, Math.floor(i / 24)), 255], i * 4);
  return reduce(pixels, 24, 24);
};
const COVERS = {
  none: null,
  black: cover(() => [0, 0, 0]),
  white: cover(() => [255, 255, 255]),
  yellow: cover(() => [255, 240, 0]),
  blue: cover(() => [10, 20, 255]),
  halves: cover((x) => (x < 12 ? [0, 0, 0] : [255, 255, 255])),
  noisy: cover((x, y) => [(x * 97 + y * 31) % 256, (x * 13 + y * 71) % 256, (x * 53 + y * 11) % 256]),
};
const PANE = { x: 10, y: 60, width: 80, height: 60, radius: 22 };

function picture(theme, name, panes = [PANE]) {
  const pixels = new Uint8ClampedArray(100 * 160 * 4);
  paint(pixels, 100, 160, toLook(COVERS[name], LOOKS[theme]), LOOKS[theme], panes);
  return (x, y) => [...pixels.slice((y * 100 + x) * 4, (y * 100 + x) * 4 + 3)];
}

for (const [theme, rules] of [['dark', darkCss], ['light', lightCss]]) {
  test(`text stays readable on every cover (${theme})`, () => {
    for (const name of Object.keys(COVERS)) {
      const at = picture(theme, name);
      for (let y = 0; y < 160; y += 3) {
        for (let x = 0; x < 100; x += 3) {
          const back = at(x, y);
          const row = over(color(rules, 'selected'), back);
          for (const [ink, on, least] of [['text', back, 7], ['muted', back, 4.5], ['muted', row, 4.5], ['warning', back, 4.5]]) {
            const found = contrast(over(color(rules, ink), on), on);
            assert.ok(found >= least, `${ink} on ${name} at ${x},${y}: ${found.toFixed(2)}`);
          }
        }
      }
    }
  });
}

test('glass changes only the inside of its pane', () => {
  const [plain, glass] = [picture('dark', 'noisy', []), picture('dark', 'noisy')];
  assert.deepEqual(glass(50, 20), plain(50, 20));
  assert.deepEqual(glass(10, 60), plain(10, 60), 'the round corner is outside');
  assert.ok(glass(50, 90)[0] > plain(50, 90)[0]);
});

test('a cover gives its colors to the background', () => {
  const [r, , b] = picture('dark', 'blue', [])(50, 80);
  assert.ok(b > r + 20);
  const left = picture('dark', 'halves', []);
  assert.ok(left(95, 80)[0] > left(5, 80)[0] + 20);
});
