//! Paints the window background: the blurred cover, with glass panes that bend
//! it at their edges. It is painted once per cover or window size, so showing
//! it costs no more than showing a picture.

use crate::covers::Pixels;
use slint::{Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer};

/// The cover is reduced to this many cells each way; fewer means more blur.
const GRID: usize = 12;
const SATURATION: f32 = 1.25;
/// Covers darker than this stay darker than others, instead of turning their
/// noise into colors.
const DIM: f32 = 28.0;

/// Colors and light of one theme. Text has to stay readable on it, which the
/// tests check with the text colors from widgets.slint.
struct Look {
    /// The gradient shown without a cover: top left, top right, bottom left,
    /// bottom right.
    corners: [Color; 4],
    /// What black and the brightest part of a cover become.
    cover: [f32; 2],
    /// Turn the dark parts of a cover into pale versions of its main color.
    pale: bool,
    /// How much of the backdrop glass lets through, and how much white it adds.
    glass: [f32; 2],
    shadow: f32,
    /// Strength of the rim in the shade, and what the light adds to it.
    rim: [f32; 2],
}

const DARK: Look = Look {
    corners: [[74.0, 40.0, 134.0], [54.0, 42.0, 126.0], [72.0, 28.0, 92.0], [24.0, 16.0, 50.0]],
    cover: [16.0, 54.0],
    pale: false,
    glass: [0.86, 0.08],
    shadow: 0.30,
    rim: [0.07, 0.26],
};

const LIGHT: Look = Look {
    corners: [[204.0, 186.0, 248.0], [220.0, 208.0, 252.0], [240.0, 204.0, 234.0], [234.0, 228.0, 250.0]],
    cover: [184.0, 242.0],
    pale: true,
    glass: [0.55, 0.45],
    shadow: 0.13,
    rim: [0.40, 0.55],
};
// Shape of the glass, before screen scaling.
const BEVEL: f32 = 18.0;
const BEND: f32 = 90.0;
const SHADOW_SIZE: f32 = 26.0;
const SHADOW_DROP: f32 = 8.0;
/// Where the light comes from: above, slightly from the left.
const LIGHT_FROM: [f32; 2] = [-0.5, -0.866];

type Color = [f32; 3];

/// The main color while there is no cover: the purple of the icon.
const NO_COVER: Color = [0.72, 0.58, 1.0];

/// How much light the ball of the play button gives off: with a color, without.
const ORB: (f32, f32) = (0.20, 0.13);

/// How much light a color value gives off, both from 0 to 1.
fn linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn encoded(light: f32) -> f32 {
    if light <= 0.0031308 {
        light * 12.92
    } else {
        1.055 * light.powf(1.0 / 2.4) - 0.055
    }
}

/// How bright a color looks, given how much light it gives off.
fn luminance([r, g, b]: Color) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// A glass pane in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pane {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
}

/// The cover as a few blurred cells, from 0 to 1. Empty without a cover.
#[derive(Default)]
pub struct Backdrop {
    cover: Vec<Color>,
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
        let mut cover: Vec<Color> = sums
            .into_iter()
            .map(|(sum, count)| {
                let color = sum.map(|total| total / count.max(1.0));
                let gray = color.iter().sum::<f32>() / 3.0;
                color.map(|c| (gray + (c - gray) * SATURATION).max(0.0))
            })
            .collect();
        let brightest = cover.iter().flatten().copied().fold(DIM, f32::max);
        cover.iter_mut().flatten().for_each(|c| *c /= brightest);
        Backdrop { cover }
    }

    /// The average color at full brightness; colorful cells count more.
    fn main_color(&self) -> Color {
        let mut sum = [0.01f32; 3];
        for cell in &self.cover {
            let high = cell.iter().copied().fold(0.0, f32::max);
            let low = cell.iter().copied().fold(1.0, f32::min);
            for (total, c) in sum.iter_mut().zip(cell) {
                *total += c * (0.05 + high - low);
            }
        }
        let high = sum.iter().copied().fold(0.0, f32::max);
        sum.map(|total| total / high)
    }

    /// The color of the cover for bars, a stronger one for text, a deeper one for
    /// glass with text on it, and one for the play button. Each is as bright as
    /// it takes to be readable on every background of the theme, which the tests
    /// check.
    pub fn accents(&self, light: bool) -> [[u8; 3]; 4] {
        let main = if self.cover.is_empty() { NO_COVER } else { self.main_color() };
        let low = main.iter().copied().fold(1.0, f32::min);
        // Covers without a color get white or black, not a dull gray.
        let colorful = ((1.0 - low) / 0.3).min(1.0);
        let color = main.map(|c| linear((1.0 - (1.0 - c) * 1.35).max(0.0)));
        let own = luminance(color);
        let goals = if light {
            [(0.07, 0.012), (0.030, 0.012), (0.27, 0.40), ORB]
        } else {
            [(0.45, 0.86), (0.69, 1.0), (0.25, 0.19), ORB]
        };
        goals.map(|(goal, gray)| {
            let goal = gray + (goal - gray) * colorful;
            // Darker by dimming it, brighter by adding white.
            let color =
                color.map(|c| if goal <= own { c * goal / own } else { c + (1.0 - c) * (goal - own) / (1.0 - own) });
            color.map(|c| (encoded(c) * 255.0).round() as u8)
        })
    }

    fn cells(&self, look: &Look) -> Cells {
        let [top_left, top_right, bottom_left, bottom_right] = look.corners;
        let mix = |a: f32, b: f32, share: f32| a + (b - a) * share;
        let main = self.main_color();
        let cell = |i: usize| -> Color {
            if let Some(cover) = self.cover.get(i) {
                let to_look = |c: f32| mix(look.cover[0], look.cover[1], c);
                if !look.pale {
                    return cover.map(to_look);
                }
                let bright = cover.iter().copied().fold(0.0, f32::max);
                return std::array::from_fn(|c| {
                    let own = if bright > 0.0 { cover[c] / bright } else { main[c] };
                    to_look(mix(main[c], own, bright)) * mix(0.94, 1.0, bright)
                });
            }
            let across = (i % GRID) as f32 / (GRID - 1) as f32;
            let down = (i / GRID) as f32 / (GRID - 1) as f32;
            std::array::from_fn(|c| {
                mix(mix(top_left[c], top_right[c], across), mix(bottom_left[c], bottom_right[c], across), down)
            })
        };
        Cells((0..GRID * GRID).map(cell).collect())
    }
}

/// The backdrop in the colors of a theme.
struct Cells(Vec<Color>);

impl Cells {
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
            std::array::from_fn(|c| rows.iter().map(|(row, share)| self.0[row * GRID + column][c] * share).sum())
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
pub fn paint(
    backdrop: &Backdrop,
    light: bool,
    width: u32,
    height: u32,
    scale: f32,
    panes: &[Pane],
) -> SharedPixelBuffer<Rgb8Pixel> {
    let mut picture = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    if width == 0 || height == 0 {
        return picture;
    }
    let look = if light { &LIGHT } else { &DARK };
    let cells = &backdrop.cells(look);
    let columns: Vec<_> = (0..width).map(|x| Cells::weights((x as f32 + 0.5) / width as f32)).collect();
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let rows = (height as usize).div_ceil(workers);
    std::thread::scope(|scope| {
        for (part, pixels) in picture.make_mut_slice().chunks_mut(rows * width as usize).enumerate() {
            let columns = &columns;
            scope.spawn(move || {
                for (i, line) in pixels.chunks_mut(width as usize).enumerate() {
                    let y = part * rows + i;
                    paint_line(cells, look, line, y, height, scale, panes, columns);
                }
            });
        }
    });
    picture
}

#[allow(clippy::too_many_arguments)]
fn paint_line(
    backdrop: &Cells,
    look: &Look,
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
    let near: Vec<&Pane> = panes.iter().filter(|p| py > p.y - reach && py < p.y + p.height + reach).collect();
    let cells = backdrop.line(py / height);
    for (x, pixel) in line.iter_mut().enumerate() {
        let px = x as f32 + 0.5;
        let mut color = Cells::in_line(&cells, &columns[x]);
        for pane in near.iter().filter(|p| px > p.x - reach && px < p.x + p.width + reach) {
            let (distance, out) = pane.edge(px, py);
            let covered = (0.5 - distance).clamp(0.0, 1.0);
            if covered < 1.0 {
                let (far, _) = pane.edge(px, py - SHADOW_DROP * scale);
                let fade = 1.0 - (far / (SHADOW_SIZE * scale)).clamp(0.0, 1.0);
                color = color.map(|c| c * (1.0 - look.shadow * fade * fade));
            }
            if covered > 0.0 {
                let glass =
                    through_glass(backdrop, look, color, [px, py], [width, height], -distance / scale, out, scale);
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
#[allow(clippy::too_many_arguments)]
fn through_glass(
    backdrop: &Cells,
    look: &Look,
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
        let facing = out[0] * LIGHT_FROM[0] + out[1] * LIGHT_FROM[1];
        // The far side catches the light too, but less.
        let lit = if facing > 0.0 { facing } else { -0.5 * facing };
        let rim = (1.0 - (depth - 0.6).abs() / 0.9).clamp(0.0, 1.0);
        shine = rim * (look.rim[0] + look.rim[1] * lit) + 0.05 * t * t * lit;
    }
    color.map(|c| {
        let tinted = c * look.glass[0] + 255.0 * look.glass[1];
        tinted + (255.0 - tinted) * shine
    })
}

/// Between 0 and 1, different for every pixel but always the same picture.
fn noise(x: u32, y: u32) -> f32 {
    let mut n = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77);
    n = (n ^ (n >> 15)).wrapping_mul(0x2C1B_3C6D);
    (n >> 16) as f32 / 65536.0
}

/// A piece of the background that gets solid towards the bottom, or towards the
/// top. Laid over the end of a list, it lets the rows fade out.
pub fn fade(picture: &SharedPixelBuffer<Rgb8Pixel>, area: Pane, upwards: bool) -> SharedPixelBuffer<Rgba8Pixel> {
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
        let step = if upwards { height - y as u32 } else { y as u32 + 1 };
        let a = (255 * step / height) as u8;
        for (to, p) in row.iter_mut().zip(&from[left as usize..]) {
            *to = Rgba8Pixel { r: p.r, g: p.g, b: p.b, a };
        }
    }
    piece
}

/// The picture with a hole that has a soft edge and grows with the progress,
/// from nothing at 0 until nothing is left at 1. Colors come premultiplied.
pub fn hole(
    picture: &SharedPixelBuffer<Rgba8Pixel>,
    from: [f32; 2],
    progress: f32,
    soft: f32,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let (width, height) = (picture.width(), picture.height());
    let mut rest = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    if width == 0 || height == 0 {
        return rest;
    }
    let farthest = |at: f32, size: u32| at.abs().max((size as f32 - at).abs());
    let reach = farthest(from[0], width).hypot(farthest(from[1], height));
    let outer = progress * (reach + soft);
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let rows = (height as usize).div_ceil(workers);
    let length = width as usize;
    std::thread::scope(|scope| {
        let parts = rest.make_mut_slice().chunks_mut(rows * length).zip(picture.as_slice().chunks(rows * length));
        for (part, (to, old)) in parts.enumerate() {
            scope.spawn(move || {
                for (i, (to, old)) in to.chunks_mut(length).zip(old.chunks(length)).enumerate() {
                    let down = (part * rows + i) as f32 + 0.5 - from[1];
                    for (x, (to, old)) in to.iter_mut().zip(old).enumerate() {
                        let across = x as f32 + 0.5 - from[0];
                        let gone = (outer - (across * across + down * down).sqrt()) / soft;
                        let left = 1.0 - gone.clamp(0.0, 1.0);
                        let share = (left * left * (3.0 - 2.0 * left) * 256.0) as u32;
                        let part_of = |c: u8| ((c as u32 * share) >> 8) as u8;
                        *to = Rgba8Pixel { r: part_of(old.r), g: part_of(old.g), b: part_of(old.b), a: part_of(255) };
                    }
                }
            });
        }
    });
    rest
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

    fn contrast(a: Color, b: Color) -> f32 {
        let [a, b] = [a, b].map(|color| luminance(color.map(|c| linear(c / 255.0))));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_on_every_cover() {
        // Theme.muted, Theme.dim and Theme.selected in widgets.slint: strengths
        // of the same color. Pointing at a row changes it less than selecting it.
        let dark = (false, [255.0, 255.0, 255.0], 0.75, 0.55, 0.12);
        let light = (true, [23.0, 21.0, 28.0], 0.8, 0.6, 0.08);
        let over = |back: Color, (color, strength): (Color, f32)| -> Color {
            std::array::from_fn(|c| back[c] + (color[c] - back[c]) * strength)
        };
        let covers: [fn(u32, u32) -> [u8; 3]; 9] = [
            |_, _| [255, 255, 255],
            |_, _| [255, 255, 0],
            |_, _| [0, 255, 255],
            |x, y| if (x / 10 + y / 10) % 2 == 0 { [255, 255, 255] } else { [0, 0, 0] },
            |x, _| [(x * 4) as u8, 255, 0],
            |_, _| [0, 0, 0],
            |_, _| [255, 0, 0],
            |_, _| [0, 0, 255],
            |x, _| if x < 30 { [90, 20, 130] } else { [250, 230, 160] },
        ];
        let mut backdrops: Vec<_> = covers.into_iter().map(|c| Backdrop::new(&cover(c))).collect();
        backdrops.push(Backdrop::default());
        for (is_light, color, muted, dim, selected) in [dark, light] {
            for (n, backdrop) in backdrops.iter().enumerate() {
                let accents = backdrop.accents(is_light);
                for around in
                    [0.0, 1.0].into_iter().flat_map(|sign| crate::orb::tests::around_the_sign(accents[3], sign))
                {
                    let contrast = contrast([255.0; 3], around);
                    assert!(contrast >= 3.0, "cover {n}: the sign on {around:?} gives {contrast}");
                }
                let accents = accents.map(|a| a.map(f32::from));
                let picture = paint(backdrop, is_light, 240, 160, 1.0, &[PANE]);
                for (i, p) in picture.as_slice().iter().enumerate() {
                    let (x, y) = ((i % 240) as f32 + 0.5, (i / 240) as f32 + 0.5);
                    // Text never touches the lit rim itself.
                    if PANE.edge(x, y).0.abs() < 6.0 {
                        continue;
                    }
                    let plain = [p.r, p.g, p.b].map(f32::from);
                    // Buttons of tinted glass that the pointer lights up: Theme.glass,
                    // what Glass in widgets.slint adds to it, and Theme.shine. Their
                    // text is in the middle, where the color has lost a tenth and
                    // the shine most of its strength.
                    let shine = if is_light { 0.55 } else { 0.22 };
                    let button = over(over(plain, (accents[2], (0.56 + 0.10) * 0.9)), ([255.0; 3], shine * 0.2));
                    let on_button = contrast(color, button);
                    assert!(on_button >= 4.5, "light {is_light}, cover {n}: a button of {button:?} gives {on_button}");
                    // The song that plays lies on a little of the same glass.
                    let playing = over(plain, (accents[2], if is_light { 0.16 } else { 0.17 }));
                    for back in [plain, over(plain, (color, selected)), playing] {
                        // Large text may stand out less.
                        for (strength, enough) in [(muted, 4.5), (dim, 3.0)] {
                            let contrast = contrast(over(back, (color, strength)), back);
                            assert!(
                                contrast >= enough,
                                "light {is_light}, cover {n} at {x},{y}: {back:?} gives {contrast}"
                            );
                        }
                        for (accent, enough) in accents.into_iter().zip([3.0, 4.5]) {
                            let contrast = contrast(accent, back);
                            assert!(
                                contrast >= enough,
                                "light {is_light}, cover {n} at {x},{y}: {accent:?} on {back:?} gives {contrast}"
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn light_theme_has_no_gray_patches_on_colorful_covers() {
        // Half black, half red: both halves have to become a kind of pink.
        let backdrop = Backdrop::new(&cover(|x, _| if x < 30 { [0, 0, 0] } else { [200, 20, 20] }));
        let picture = paint(&backdrop, true, 240, 160, 1.0, &[]);
        assert!(picture.as_slice().iter().all(|p| p.r as i32 - p.g as i32 > 30));
    }

    #[test]
    fn a_hole_grows_until_nothing_is_left() {
        let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(90, 60);
        picture.make_mut_slice().fill(Rgba8Pixel { r: 200, g: 100, b: 0, a: 255 });
        let left = |progress| {
            let rest = hole(&picture, [20.0, 10.0], progress, 25.0);
            assert!(rest.as_slice().iter().all(|p| p.r <= p.a && p.g <= p.r && p.b == 0));
            rest.as_slice().iter().map(|p| p.a as u32).collect::<Vec<_>>()
        };
        assert!(left(0.0).iter().all(|a| *a == 255));
        assert!(left(1.0).iter().all(|a| *a == 0));
        let half = left(0.5);
        assert!(half[10 * 90 + 20] == 0 && half[59 * 90 + 89] == 255);
        // The edge is soft, and nothing comes back.
        assert!(half.iter().any(|a| (50..200).contains(a)));
        assert!(left(0.6).iter().zip(&half).all(|(later, earlier)| later <= earlier));
        assert_eq!(hole(&SharedPixelBuffer::new(0, 0), [0.0, 0.0], 0.5, 25.0).width(), 0);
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
        let steep = Backdrop::new(&cover(|x, _| [if x < 8 { 0 } else { 255 }; 3]));
        let picture = |panes: &[Pane]| paint(&steep, false, 240, 160, 1.0, panes);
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
            let picture = paint(&backdrop, true, width, height, 1.5, &[PANE]);
            assert_eq!((picture.width(), picture.height()), (width, height));
            fade(&picture, PANE, false);
        }
        assert!(Backdrop::new(&SharedPixelBuffer::new(0, 0)).cover.is_empty());
        Backdrop::new(&SharedPixelBuffer::new(3, 2));
    }

    #[test]
    fn fades_from_clear_to_solid() {
        let picture = paint(&Backdrop::default(), false, 240, 160, 1.0, &[]);
        let area = Pane { x: 10.0, y: 100.0, width: 50.0, height: 20.0, radius: 0.0 };
        let piece = fade(&picture, area, false);
        assert_eq!((piece.width(), piece.height()), (50, 20));
        assert!(piece.as_slice()[0].a < 20);
        assert_eq!(piece.as_slice()[19 * 50].a, 255);
        let piece = fade(&picture, area, true);
        assert!(piece.as_slice()[0].a == 255 && piece.as_slice()[19 * 50].a < 20);
    }
}
