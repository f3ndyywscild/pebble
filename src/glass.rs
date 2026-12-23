//! Paints the window background: the blurred cover, with glass panes that bend
//! it at their edges. It is painted once per cover or window size, so showing
//! it costs no more than showing a picture.

use crate::covers::Pixels;
use slint::{Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer};

/// The cover is reduced to this many cells each way; fewer means more blur.
const GRID: usize = 12;
/// Brightest backdrop channel; keeps white and muted text readable.
const LEVEL: f32 = 56.0;
/// Darkest backdrop channel; on pure black, glass would only be an outline.
const FLOOR: f32 = 16.0;
/// Dark covers are brightened by at most this much.
const MAX_GAIN: f32 = 2.0;
const SATURATION: f32 = 1.25;

// Shape of the glass, before screen scaling.
const BEVEL: f32 = 18.0;
const BEND: f32 = 90.0;
const SHADOW_SIZE: f32 = 26.0;
const SHADOW_DROP: f32 = 8.0;
const SHADOW: f32 = 0.30;
/// Where the light comes from: above, slightly from the left.
const LIGHT: [f32; 2] = [-0.5, -0.866];

type Color = [f32; 3];

/// A glass pane in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pane {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
}

/// The cover as a few blurred cells.
pub struct Backdrop {
    cells: Vec<Color>,
}

impl Default for Backdrop {
    /// Shown until there is a cover: slate, lighter towards the top left.
    fn default() -> Self {
        let cells = (0..GRID * GRID)
            .map(|i| {
                let far = ((i % GRID) + (i / GRID)) as f32 / (2 * GRID - 2) as f32;
                [46.0 - 24.0 * far, 52.0 - 26.0 * far, 64.0 - 30.0 * far]
            })
            .collect();
        Backdrop { cells }
    }
}

impl Backdrop {
    pub fn new(cover: &Pixels) -> Self {
        let (width, height) = (cover.width() as usize, cover.height() as usize);
        if width == 0 || height == 0 {
            return Self::default();
        }
        let mut sums = vec![([0f32; 3], 0f32); GRID * GRID];
        for (i, p) in cover.as_slice().iter().enumerate() {
            let cell = (i / width * GRID / height) * GRID + i % width * GRID / width;
            let (sum, count) = &mut sums[cell];
            for (total, channel) in sum.iter_mut().zip([p.r, p.g, p.b]) {
                *total += channel as f32;
            }
            *count += 1.0;
        }
        let mut cells: Vec<Color> = sums
            .into_iter()
            .map(|(sum, count)| {
                let color = sum.map(|total| total / count.max(1.0));
                let gray = color.iter().sum::<f32>() / 3.0;
                color.map(|c| (gray + (c - gray) * SATURATION).max(0.0))
            })
            .collect();
        let brightest = cells.iter().flatten().copied().fold(1.0, f32::max);
        let gain = (LEVEL / brightest).min(MAX_GAIN);
        cells.iter_mut().flatten().for_each(|c| *c = FLOOR + *c * gain * (LEVEL - FLOOR) / LEVEL);
        Backdrop { cells }
    }

    /// The four cells around a place and how much each counts (cubic B-spline,
    /// so no cell borders show).
    fn weights(place: f32) -> [(usize, f32); 4] {
        let place = place.clamp(0.0, 1.0) * GRID as f32 - 0.5;
        let start = place.floor();
        let t = place - start;
        let s = 1.0 - t;
        let shares = [
            s * s * s / 6.0,
            (3.0 * t * t * t - 6.0 * t * t + 4.0) / 6.0,
            (3.0 * s * s * s - 6.0 * s * s + 4.0) / 6.0,
            t * t * t / 6.0,
        ];
        std::array::from_fn(|i| ((start as i32 + i as i32 - 1).clamp(0, GRID as i32 - 1) as usize, shares[i]))
    }

    /// One line across the backdrop, still as cells.
    fn line(&self, v: f32) -> [Color; GRID] {
        let rows = Self::weights(v);
        std::array::from_fn(|column| {
            std::array::from_fn(|c| rows.iter().map(|(row, share)| self.cells[row * GRID + column][c] * share).sum())
        })
    }

    fn in_line(line: &[Color; GRID], columns: &[(usize, f32); 4]) -> Color {
        std::array::from_fn(|c| columns.iter().map(|(column, share)| line[*column][c] * share).sum())
    }

    fn at(&self, u: f32, v: f32) -> Color {
        Self::in_line(&self.line(v), &Self::weights(u))
    }
}

impl Pane {
    /// Distance to the edge (negative inside) and the direction out of the pane.
    fn edge(&self, x: f32, y: f32) -> (f32, [f32; 2]) {
        let (half_w, half_h) = (self.width / 2.0, self.height / 2.0);
        let radius = self.radius.min(half_w).min(half_h);
        let (dx, dy) = (x - self.x - half_w, y - self.y - half_h);
        let (qx, qy) = (dx.abs() - half_w + radius, dy.abs() - half_h + radius);
        if qx > 0.0 && qy > 0.0 {
            let length = qx.hypot(qy);
            (length - radius, [qx / length * dx.signum(), qy / length * dy.signum()])
        } else if qx > qy {
            (qx - radius, [dx.signum(), 0.0])
        } else {
            (qy - radius, [0.0, dy.signum()])
        }
    }
}

/// Paints the whole background of a window of this size.
pub fn paint(backdrop: &Backdrop, width: u32, height: u32, scale: f32, panes: &[Pane]) -> SharedPixelBuffer<Rgb8Pixel> {
    let mut picture = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    if width == 0 || height == 0 {
        return picture;
    }
    let columns: Vec<_> = (0..width).map(|x| Backdrop::weights((x as f32 + 0.5) / width as f32)).collect();
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let rows = (height as usize).div_ceil(workers);
    std::thread::scope(|scope| {
        for (part, pixels) in picture.make_mut_slice().chunks_mut(rows * width as usize).enumerate() {
            let columns = &columns;
            scope.spawn(move || {
                for (i, line) in pixels.chunks_mut(width as usize).enumerate() {
                    let y = part * rows + i;
                    paint_line(backdrop, line, y, height, scale, panes, columns);
                }
            });
        }
    });
    picture
}

fn paint_line(
    backdrop: &Backdrop,
    line: &mut [Rgb8Pixel],
    y: usize,
    height: u32,
    scale: f32,
    panes: &[Pane],
    columns: &[[(usize, f32); 4]],
) {
    let (width, height) = (line.len() as f32, height as f32);
    let reach = (SHADOW_SIZE + SHADOW_DROP) * scale;
    let py = y as f32 + 0.5;
    let near: Vec<&Pane> =
        panes.iter().filter(|p| py > p.y - reach && py < p.y + p.height + reach).collect();
    let cells = backdrop.line(py / height);
    for (x, pixel) in line.iter_mut().enumerate() {
        let px = x as f32 + 0.5;
        let mut color = Backdrop::in_line(&cells, &columns[x]);
        for pane in near.iter().filter(|p| px > p.x - reach && px < p.x + p.width + reach) {
            let (distance, out) = pane.edge(px, py);
            let covered = (0.5 - distance).clamp(0.0, 1.0);
            if covered < 1.0 {
                let (far, _) = pane.edge(px, py - SHADOW_DROP * scale);
                let fade = 1.0 - (far / (SHADOW_SIZE * scale)).clamp(0.0, 1.0);
                color = color.map(|c| c * (1.0 - SHADOW * fade * fade));
            }
            if covered > 0.0 {
                let glass = through_glass(backdrop, color, [px, py], [width, height], -distance / scale, out, scale);
                color = std::array::from_fn(|i| color[i] + (glass[i] - color[i]) * covered);
            }
        }
        // A little noise hides the steps between similar dark colors.
        let noise = noise(x as u32, y as u32);
        let [r, g, b] = color.map(|c| (c + noise).clamp(0.0, 255.0) as u8);
        *pixel = Rgb8Pixel { r, g, b };
    }
}

/// What is seen through a pane at this depth from its edge.
fn through_glass(
    backdrop: &Backdrop,
    straight: Color,
    at: [f32; 2],
    size: [f32; 2],
    depth: f32,
    out: [f32; 2],
    scale: f32,
) -> Color {
    let mut color = straight;
    let mut shine = 0.0;
    if depth < BEVEL {
        // The edge is a quarter circle, so it bends more the closer it gets.
        let t = 1.0 - depth.max(0.0) / BEVEL;
        let bend = (1.0 - (1.0 - t * t).max(0.0).sqrt()) * BEND * scale;
        color = backdrop.at((at[0] - out[0] * bend) / size[0], (at[1] - out[1] * bend) / size[1]);
        let facing = out[0] * LIGHT[0] + out[1] * LIGHT[1];
        // The far side catches the light too, but less.
        let lit = if facing > 0.0 { facing } else { -0.5 * facing };
        let rim = (1.0 - (depth - 0.6).abs() / 0.9).clamp(0.0, 1.0);
        shine = rim * (0.07 + 0.26 * lit) + 0.05 * t * t * lit;
    }
    color.map(|c| {
        let tinted = c * 0.86 + 255.0 * 0.08;
        tinted + (255.0 - tinted) * shine
    })
}

/// Between 0 and 1, different for every pixel but always the same picture.
fn noise(x: u32, y: u32) -> f32 {
    let mut n = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77);
    n = (n ^ (n >> 15)).wrapping_mul(0x2C1B_3C6D);
    (n >> 16) as f32 / 65536.0
}

/// A piece of the background that gets solid towards the bottom. Laid over the
/// end of a list, it lets the rows fade out.
pub fn fade(picture: &SharedPixelBuffer<Rgb8Pixel>, area: Pane) -> SharedPixelBuffer<Rgba8Pixel> {
    let left = (area.x.max(0.0) as u32).min(picture.width());
    let top = (area.y.max(0.0) as u32).min(picture.height());
    let width = (area.width.max(0.0) as u32).min(picture.width() - left);
    let height = (area.height.max(0.0) as u32).min(picture.height() - top);
    let mut piece = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    if width == 0 || height == 0 {
        return piece;
    }
    let source = picture.as_slice().chunks(picture.width() as usize).skip(top as usize);
    for (y, (row, from)) in piece.make_mut_slice().chunks_mut(width as usize).zip(source).enumerate() {
        let a = (255 * (y as u32 + 1) / height) as u8;
        for (to, p) in row.iter_mut().zip(&from[left as usize..]) {
            *to = Rgba8Pixel { r: p.r, g: p.g, b: p.b, a };
        }
    }
    piece
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANE: Pane = Pane { x: 20.0, y: 20.0, width: 200.0, height: 120.0, radius: 24.0 };

    fn cover(color: impl Fn(u32, u32) -> [u8; 3]) -> Pixels {
        let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(60, 60);
        for (i, p) in pixels.make_mut_slice().iter_mut().enumerate() {
            let [r, g, b] = color(i as u32 % 60, i as u32 / 60);
            *p = Rgb8Pixel { r, g, b };
        }
        pixels
    }

    fn luminance(color: [f32; 3]) -> f32 {
        let [r, g, b] = color.map(|c| {
            let c = c / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    #[test]
    fn muted_text_is_readable_on_every_cover() {
        // Theme.muted in widgets.slint is white at this strength.
        const MUTED: f32 = 0.72;
        let covers: [fn(u32, u32) -> [u8; 3]; 6] = [
            |_, _| [255, 255, 255],
            |_, _| [255, 255, 0],
            |_, _| [0, 255, 255],
            |x, y| if (x / 10 + y / 10) % 2 == 0 { [255, 255, 255] } else { [0, 0, 0] },
            |x, _| [(x * 4) as u8, 255, 0],
            |_, _| [0, 0, 0],
        ];
        for (n, color) in covers.into_iter().enumerate() {
            let picture = paint(&Backdrop::new(&cover(color)), 240, 160, 1.0, &[PANE]);
            for (i, p) in picture.as_slice().iter().enumerate() {
                let (x, y) = ((i % 240) as f32 + 0.5, (i / 240) as f32 + 0.5);
                // Text never touches the lit rim itself.
                if PANE.edge(x, y).0.abs() < 6.0 {
                    continue;
                }
                // Pointing at a row lightens what is behind it (Theme.hover).
                let back = [p.r, p.g, p.b].map(|c| c as f32 + (255.0 - c as f32) * 0.08);
                let text = back.map(|c| c + (255.0 - c) * MUTED);
                let contrast = (luminance(text) + 0.05) / (luminance(back) + 0.05);
                assert!(contrast >= 4.5, "cover {n} at {x},{y}: {back:?} gives {contrast}");
            }
        }
    }

    #[test]
    fn edges_point_outwards() {
        assert_eq!(PANE.edge(20.0, 80.0), (0.0, [-1.0, 0.0]));
        assert_eq!(PANE.edge(120.0, 140.0), (0.0, [0.0, 1.0]));
        assert!(PANE.edge(120.0, 80.0).0 < -50.0);
        let (corner, out) = PANE.edge(20.0, 20.0);
        assert!(corner > 9.0 && out[0] < 0.0 && out[1] < 0.0);
    }

    #[test]
    fn glass_bends_the_backdrop_at_its_edge() {
        let picture = |panes: &[Pane]| paint(&Backdrop::new(&cover(|x, _| [(x * 4) as u8; 3])), 240, 160, 1.0, panes);
        let (plain, glass) = (picture(&[]), picture(&[PANE]));
        let step = |p: &SharedPixelBuffer<Rgb8Pixel>, a: usize, b: usize| {
            p.as_slice()[80 * 240 + b].r as i32 - p.as_slice()[80 * 240 + a].r as i32
        };
        // Brightness rises to the right; near the left edge glass turns that around.
        assert!(step(&plain, 24, 34) > 0);
        assert!(step(&glass, 24, 34) < 0);
    }

    #[test]
    fn odd_sizes_do_not_break_it() {
        let backdrop = Backdrop::default();
        for (width, height) in [(0, 0), (1, 1), (3, 700), (700, 3)] {
            let picture = paint(&backdrop, width, height, 1.5, &[PANE]);
            assert_eq!((picture.width(), picture.height()), (width, height));
            fade(&picture, PANE);
        }
        assert_eq!(Backdrop::new(&SharedPixelBuffer::new(0, 0)).cells.len(), GRID * GRID);
        Backdrop::new(&SharedPixelBuffer::new(3, 2));
    }

    #[test]
    fn fades_from_clear_to_solid() {
        let picture = paint(&Backdrop::default(), 240, 160, 1.0, &[]);
        let piece = fade(&picture, Pane { x: 10.0, y: 100.0, width: 50.0, height: 20.0, radius: 0.0 });
        assert_eq!((piece.width(), piece.height()), (50, 20));
        assert!(piece.as_slice()[0].a < 20);
        assert_eq!(piece.as_slice()[19 * 50].a, 255);
    }
}
