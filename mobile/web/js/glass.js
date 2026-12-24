// Paints the background: the blurred cover, with glass panes that bend it at
// their edges. The same picture as src/glass.rs of the Windows version, painted
// once per cover or screen size. The rim and shadow of a pane are drawn by CSS.

/** The cover is reduced to this many cells each way; fewer means more blur. */
const GRID = 12;
const SATURATION = 1.25;
/** Covers darker than this stay darker, instead of turning noise into colors. */
const DIM = 28;
const BEVEL = 18;
const BEND = 90;

/** Text has to stay readable on these; the tests check it with style.css. */
export const LOOKS = {
  dark: {
    corners: [[74, 40, 134], [54, 42, 126], [72, 28, 92], [24, 16, 50]],
    cover: [16, 54],
    pale: false,
    glass: [0.86, 0.08],
  },
  light: {
    corners: [[204, 186, 248], [220, 208, 252], [240, 204, 234], [234, 228, 250]],
    cover: [184, 242],
    pale: true,
    glass: [0.55, 0.45],
  },
};

const mix = (a, b, share) => a + (b - a) * share;

/** Reduces RGBA pixels to a few blurred cells, from 0 to 1. */
export function reduce(pixels, width, height) {
  const sums = new Float64Array(GRID * GRID * 4);
  for (let i = 0; i < width * height; i++) {
    const row = Math.floor((Math.floor(i / width) * GRID) / height);
    const cell = (row * GRID + Math.floor(((i % width) * GRID) / width)) * 4;
    for (let c = 0; c < 3; c++) sums[cell + c] += pixels[i * 4 + c];
    sums[cell + 3]++;
  }
  const cells = [];
  let brightest = DIM;
  for (let i = 0; i < GRID * GRID; i++) {
    const color = [0, 1, 2].map((c) => sums[i * 4 + c] / Math.max(sums[i * 4 + 3], 1));
    const gray = (color[0] + color[1] + color[2]) / 3;
    const strong = color.map((c) => Math.max(gray + (c - gray) * SATURATION, 0));
    brightest = Math.max(brightest, ...strong);
    cells.push(strong);
  }
  return cells.map((color) => color.map((c) => c / brightest));
}

/** The average color at full brightness; colorful cells count more. */
function mainColor(cover) {
  const sum = [0.01, 0.01, 0.01];
  for (const cell of cover) {
    const weight = 0.05 + Math.max(...cell) - Math.min(...cell);
    cell.forEach((c, i) => { sum[i] += c * weight; });
  }
  const high = Math.max(...sum);
  return sum.map((c) => c / high);
}

/** The cells in the colors of a theme; a plain gradient without a cover. */
export function toLook(cover, look) {
  const cells = new Float32Array(GRID * GRID * 3);
  const main = cover && mainColor(cover);
  const [topLeft, topRight, bottomLeft, bottomRight] = look.corners;
  for (let i = 0; i < GRID * GRID; i++) {
    const across = (i % GRID) / (GRID - 1);
    const down = Math.floor(i / GRID) / (GRID - 1);
    const bright = cover ? Math.max(...cover[i]) : 0;
    for (let c = 0; c < 3; c++) {
      let value;
      if (!cover) {
        value = mix(mix(topLeft[c], topRight[c], across), mix(bottomLeft[c], bottomRight[c], across), down);
      } else if (!look.pale) {
        value = mix(...look.cover, cover[i][c]);
      } else {
        const own = bright > 0 ? cover[i][c] / bright : main[c];
        value = mix(...look.cover, mix(main[c], own, bright)) * mix(0.94, 1, bright);
      }
      cells[i * 3 + c] = value;
    }
  }
  return cells;
}

/**
 * The four cells around a place and how much each counts (cubic B-spline, so
 * no cell borders show).
 */
function weigh(place, at, indexes, shares) {
  const scaled = Math.min(Math.max(place, 0), 1) * GRID - 0.5;
  const start = Math.floor(scaled);
  const t = scaled - start;
  const s = 1 - t;
  shares[at] = (s * s * s) / 6;
  shares[at + 1] = (3 * t * t * t - 6 * t * t + 4) / 6;
  shares[at + 2] = (3 * s * s * s - 6 * s * s + 4) / 6;
  shares[at + 3] = (t * t * t) / 6;
  for (let i = 0; i < 4; i++) indexes[at + i] = Math.min(Math.max(start + i - 1, 0), GRID - 1);
}

/** Paints into RGBA pixels. The panes are `{ x, y, width, height, radius }`. */
export function paint(pixels, width, height, cells, look, panes) {
  const columnAt = new Uint8Array(width * 4);
  const columnShare = new Float32Array(width * 4);
  for (let x = 0; x < width; x++) weigh((x + 0.5) / width, x * 4, columnAt, columnShare);
  const line = new Float32Array(GRID * 3);
  const rowAt = new Uint8Array(4);
  const rowShare = new Float32Array(4);
  const bentAt = new Uint8Array(8);
  const bentShare = new Float32Array(8);
  const color = [0, 0, 0];
  const [through, white] = [look.glass[0], look.glass[1] * 255];

  for (let y = 0; y < height; y++) {
    weigh((y + 0.5) / height, 0, rowAt, rowShare);
    for (let i = 0; i < GRID; i++) {
      for (let c = 0; c < 3; c++) {
        let sum = 0;
        for (let r = 0; r < 4; r++) sum += cells[(rowAt[r] * GRID + i) * 3 + c] * rowShare[r];
        line[i * 3 + c] = sum;
      }
    }
    const near = panes.filter((p) => y + 0.5 > p.y && y + 0.5 < p.y + p.height);
    for (let x = 0; x < width; x++) {
      for (let c = 0; c < 3; c++) {
        let sum = 0;
        for (let i = x * 4; i < x * 4 + 4; i++) sum += line[columnAt[i] * 3 + c] * columnShare[i];
        color[c] = sum;
      }
      for (const pane of near) {
        const edge = toEdge(pane, x + 0.5, y + 0.5);
        const covered = Math.min(Math.max(0.5 - edge.distance, 0), 1);
        if (!covered) continue;
        const depth = Math.max(-edge.distance, 0);
        const straight = [...color];
        if (depth < BEVEL) {
          // The edge is a quarter circle, so it bends more the closer it gets.
          const t = 1 - depth / BEVEL;
          const bend = (1 - Math.sqrt(Math.max(1 - t * t, 0))) * BEND;
          weigh((x + 0.5 - edge.x * bend) / width, 0, bentAt, bentShare);
          weigh((y + 0.5 - edge.y * bend) / height, 4, bentAt, bentShare);
          for (let c = 0; c < 3; c++) {
            let sum = 0;
            for (let r = 4; r < 8; r++) {
              for (let i = 0; i < 4; i++) sum += cells[(bentAt[r] * GRID + bentAt[i]) * 3 + c] * bentShare[r] * bentShare[i];
            }
            color[c] = sum;
          }
        }
        for (let c = 0; c < 3; c++) color[c] = mix(straight[c], color[c] * through + white, covered);
      }
      // A little noise hides the steps between similar dark colors.
      const grain = noise(x, y);
      const at = (y * width + x) * 4;
      for (let c = 0; c < 3; c++) pixels[at + c] = Math.floor(color[c] + grain);
      pixels[at + 3] = 255;
    }
  }
}

/** Distance to the edge (negative inside) and the direction out of the pane. */
function toEdge(pane, x, y) {
  const halfWidth = pane.width / 2;
  const halfHeight = pane.height / 2;
  const radius = Math.min(pane.radius, halfWidth, halfHeight);
  const dx = x - pane.x - halfWidth;
  const dy = y - pane.y - halfHeight;
  const qx = Math.abs(dx) - halfWidth + radius;
  const qy = Math.abs(dy) - halfHeight + radius;
  if (qx > 0 && qy > 0) {
    const length = Math.hypot(qx, qy);
    return { distance: length - radius, x: (qx / length) * Math.sign(dx), y: (qy / length) * Math.sign(dy) };
  }
  return qx > qy ? { distance: qx - radius, x: Math.sign(dx), y: 0 } : { distance: qy - radius, x: 0, y: Math.sign(dy) };
}

/** Between 0 and 1, different for every pixel but always the same picture. */
function noise(x, y) {
  let n = Math.imul(x, 0x9e3779b1) ^ Math.imul(y, 0x85ebca77);
  n = Math.imul(n ^ (n >>> 15), 0x2c1b3c6d);
  return (n >>> 16) / 65536;
}

/** Two canvases on top of each other; a new cover blends from one to the other. */
export class Backdrop {
  #canvases;
  #front = 0;
  #cover = null;

  constructor(canvases) {
    this.#canvases = canvases;
  }

  /** Takes the picture at this address; an empty one means the plain gradient. */
  async setCover(url) {
    if (!url) {
      this.#cover = null;
      return;
    }
    const picture = new Image();
    picture.crossOrigin = 'anonymous';
    picture.src = url;
    await picture.decode();
    const size = 64;
    const canvas = Object.assign(document.createElement('canvas'), { width: size, height: size });
    const context = canvas.getContext('2d', { willReadFrequently: true });
    context.drawImage(picture, 0, 0, size, size);
    this.#cover = reduce(context.getImageData(0, 0, size, size).data, size, size);
  }

  /** Paints the same cover without any panes. */
  paintPlain(canvas, theme) { this.#paintOn(canvas, theme, []); }

  paint(theme, panes, blend) {
    if (blend) this.#front = 1 - this.#front;
    this.#paintOn(this.#canvases[this.#front], theme, panes);
    this.#canvases[0].classList.toggle('front', this.#front === 0);
    this.#canvases[1].classList.toggle('front', this.#front === 1);
  }

  #paintOn(canvas, theme, panes) {
    const width = Math.round(innerWidth);
    const height = Math.round(innerHeight);
    if (!width || !height) return;
    Object.assign(canvas, { width, height });
    const context = canvas.getContext('2d', { alpha: false });
    const picture = context.createImageData(width, height);
    paint(picture.data, width, height, toLook(this.#cover, LOOKS[theme]), LOOKS[theme], panes);
    context.putImageData(picture, 0, 0);
  }
}
