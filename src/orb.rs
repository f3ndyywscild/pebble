//! Paints the play button: a ball of colored glass whose sign melts from
//! playing to paused. It is painted anew for every step of its motion, which is
//! cheap because it is small.

use slint::{Rgba8Pixel, SharedPixelBuffer};

/// Radius of the ball, as a share of the picture's width. The rest is for its
/// glow and for the ring that leaves it after a click.
pub const BALL: f32 = 0.30;

/// Everything that changes. Shares go from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Orb {
    pub color: [u8; 3],
    /// From the play sign to the pause sign.
    pub paused_sign: f32,
    /// How far it is pressed in; below 0 while it springs back.
    pub press: f32,
    /// The pointer is on it.
    pub lit: f32,
    /// Where the pointer is, from -1 to 1 each way. The light follows it.
    pub light: [f32; 2],
    /// The ring that leaves it: 0 at the ball, 1 when it is gone.
    pub ring: f32,
    /// Turns of the arc that shows that Pebble waits. None while it does not.
    pub wait: Option<f32>,
}

type Point = [f32; 2];

/// The sign has two halves, so that the play sign can split into two bars.
/// Drawn for a ball with a radius of 1.
const PLAY: [[Point; 4]; 2] = [
    [[-0.24, -0.34], [0.07, -0.17], [0.07, 0.17], [-0.24, 0.34]],
    [[0.05, -0.18], [0.37, 0.0], [0.37, 0.0], [0.05, 0.18]],
];
const PAUSE: [[Point; 4]; 2] = [
    [[-0.26, -0.30], [-0.10, -0.30], [-0.10, 0.30], [-0.26, 0.30]],
    [[0.10, -0.30], [0.26, -0.30], [0.26, 0.30], [0.10, 0.30]],
];
/// How round the corners of the sign are.
const ROUND: f32 = 0.045;

fn mix(a: f32, b: f32, share: f32) -> f32 {
    a + (b - a) * share
}

/// 0 up to `from`, 1 after `to`, and smooth between them.
fn step(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A soft round spot of light.
fn spot(p: Point, at: Point, size: Point) -> f32 {
    let (x, y) = ((p[0] - at[0]) / size[0], (p[1] - at[1]) / size[1]);
    let near = (1.0 - x * x - y * y).max(0.0);
    near * near
}

/// Distance to a shape with corners in clockwise order; negative inside.
fn distance(p: Point, corners: &[Point; 4]) -> f32 {
    let mut nearest = f32::MAX;
    let mut inside = false;
    for i in 0..4 {
        let (a, b) = (corners[i], corners[(i + 3) % 4]);
        let (edge, to) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
        let length = (edge[0] * edge[0] + edge[1] * edge[1]).max(1e-9);
        let along = ((to[0] * edge[0] + to[1] * edge[1]) / length).clamp(0.0, 1.0);
        nearest = nearest.min((to[0] - edge[0] * along).hypot(to[1] - edge[1] * along));
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < edge[0] * (p[1] - a[1]) / edge[1] + a[0] {
            inside = !inside;
        }
    }
    if inside {
        -nearest
    } else {
        nearest
    }
}

/// The color of the ball itself, for a ball with a radius of 1.
fn glass(p: Point, r: f32, orb: &Orb) -> [f32; 3] {
    let base = orb.color.map(|c| c as f32 / 255.0);
    // Light from above gathers at the bottom, on its way out of the glass.
    let gathered = spot(p, [-0.25 * orb.light[0], 0.92], [1.05, 0.85]);
    let dark = 1.0 - 0.34 * step(0.35, 1.0, r) * (1.0 - gathered);
    // The window in the glass: a wide soft one above and a small sharp one.
    let above = spot(p, [0.12 * orb.light[0], -0.74 + 0.06 * orb.light[1]], [0.78, 0.44]);
    let sharp = spot(p, [-0.40 + 0.16 * orb.light[0], -0.60 + 0.14 * orb.light[1]], [0.20, 0.13]);
    // The edge shines, most where it faces the light and opposite of it.
    let facing = if r > 0.0 { (-p[0] * 0.45 - p[1] * 0.89) / r } else { 0.0 };
    let rim = step(0.88, 0.97, r) * (0.20 + 0.45 * facing.max(0.0) + 0.30 * (-facing).max(0.0));
    let white = (0.62 * above + 0.85 * sharp + rim).min(1.0);
    base.map(|c| {
        let own = c * dark * (1.0 + 0.12 * orb.lit);
        // The gathered light is brighter but keeps the color.
        let deep = own + (c.sqrt() * 0.95 + 0.10 - own).max(0.0) * gathered * (0.62 + 0.20 * orb.lit);
        (deep + (1.0 - deep) * white).clamp(0.0, 1.0)
    })
}

/// How much of a point the sign covers, and how much shadow it throws there.
fn sign(p: Point, orb: &Orb, pixel: f32) -> (f32, f32) {
    let share = orb.paused_sign.clamp(0.0, 1.0);
    let halves: [[Point; 4]; 2] = std::array::from_fn(|half| {
        std::array::from_fn(|i| std::array::from_fn(|c| mix(PLAY[half][i][c], PAUSE[half][i][c], share)))
    });
    let to = |p: Point| halves.iter().map(|half| distance(p, half)).fold(f32::MAX, f32::min) - ROUND;
    let covered = (0.5 - to(p) / pixel).clamp(0.0, 1.0);
    let shadow = 1.0 - step(-0.02, 0.16, to([p[0], p[1] - 0.05]));
    (covered, shadow * 0.38)
}

/// A square picture of the button, with premultiplied colors.
pub fn paint(orb: &Orb, size: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(size, size);
    let middle = size as f32 / 2.0;
    let ball = size as f32 * BALL * (1.0 - 0.10 * orb.press);
    let glow = orb.color.map(|c| (c as f32 / 255.0).sqrt());
    let pixel = 1.0 / ball;
    // Where the ring is, from 1 at the ball to the edge of the picture.
    let ring = mix(1.0, 0.5 / BALL - 0.06, 1.0 - (1.0 - orb.ring) * (1.0 - orb.ring));
    let ring_light = 0.75 * (1.0 - orb.ring) * step(0.0, 0.08, orb.ring);
    for (i, to) in picture.make_mut_slice().iter_mut().enumerate() {
        let p = [((i as u32 % size) as f32 + 0.5 - middle) * pixel, ((i as u32 / size) as f32 + 0.5 - middle) * pixel];
        let r = p[0].hypot(p[1]);
        let mut color = [0.0f32; 3];
        let mut alpha = 0.0f32;
        let mut over = |paint: [f32; 3], share: f32| {
            color = std::array::from_fn(|c| paint[c] * share + color[c] * (1.0 - share));
            alpha = share + alpha * (1.0 - share);
        };
        // The glow is a little lower than the ball, as if it lay on the bar.
        let far = p[0].hypot(p[1] - 0.12);
        let reach = 0.5 / BALL - 0.14;
        let shine = (1.0 - ((far - 0.8) / (reach - 0.8)).clamp(0.0, 1.0)).powi(3);
        over(glow, shine * (0.42 + 0.22 * orb.lit));
        if ring_light > 0.0 {
            let on = 1.0 - step(0.0, 0.07, (r - ring).abs());
            over(glow.map(|c| mix(c, 1.0, 0.4)), on * ring_light);
        }
        if let Some(turns) = orb.wait {
            let on = 1.0 - step(0.0, 0.07, (r - 1.16).abs());
            let behind = (turns - p[0].atan2(-p[1]) / std::f32::consts::TAU).rem_euclid(1.0);
            over([1.0; 3], on * (1.0 - behind / 0.7).max(0.0) * 0.85);
        }
        let covered = (0.5 - (r - 1.0) * ball).clamp(0.0, 1.0);
        if covered > 0.0 {
            over(glass(p, r, orb), covered);
            let (white, shadow) = sign(p, orb, pixel);
            over([0.0; 3], shadow * covered);
            over([1.0; 3], white * covered);
        }
        let byte = |c: f32| (c * 255.0).round() as u8;
        *to = Rgba8Pixel { r: byte(color[0]), g: byte(color[1]), b: byte(color[2]), a: byte(alpha) };
    }
    picture
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const STILL: Orb =
        Orb { color: [138, 104, 224], paused_sign: 0.0, press: 0.0, lit: 0.0, light: [0.0; 2], ring: 1.0, wait: None };

    /// The colors of the glass right around the sign, without its shadow.
    pub fn around_the_sign(color: [u8; 3], paused_sign: f32) -> Vec<[f32; 3]> {
        let orb = Orb { color, paused_sign, ..STILL };
        let points = (0..1600).map(|i| [(i % 40) as f32 / 20.0 - 1.0, (i / 40) as f32 / 20.0 - 1.0]);
        let near = points.filter(|p| {
            let (covered, _) = sign(*p, &orb, 0.12);
            covered > 0.0 && p[0].hypot(p[1]) < 1.0
        });
        near.map(|p| glass(p, p[0].hypot(p[1]), &orb).map(|c| c * 255.0)).collect()
    }

    fn at(picture: &SharedPixelBuffer<Rgba8Pixel>, x: f32, y: f32) -> Rgba8Pixel {
        let size = picture.width() as f32;
        picture.as_slice()[(((y + 0.5) * size) as u32 * picture.width() + ((x + 0.5) * size) as u32) as usize]
    }

    #[test]
    fn the_sign_changes_from_play_to_pause() {
        let play = paint(&STILL, 160);
        let pause = paint(&Orb { paused_sign: 1.0, ..STILL }, 160);
        let is_white = |p: Rgba8Pixel| p.r > 250 && p.g > 250 && p.b > 250;
        assert!(is_white(at(&play, 0.0, 0.0)) && !is_white(at(&pause, 0.0, 0.0)), "a gap between the bars");
        assert!(is_white(at(&pause, 0.18 * BALL, 0.0)) && is_white(at(&pause, -0.18 * BALL, 0.0)));
        assert!(!is_white(at(&play, 0.25 * BALL, 0.25 * BALL)) && is_white(at(&pause, 0.2 * BALL, 0.25 * BALL)));
    }

    #[test]
    fn nothing_is_cut_off_at_the_edge_and_colors_are_premultiplied() {
        for orb in
            [STILL, Orb { ring: 0.5, wait: Some(0.3), lit: 1.0, press: -0.4, ..STILL }, Orb { ring: 0.95, ..STILL }]
        {
            let picture = paint(&orb, 84);
            for (i, p) in picture.as_slice().iter().enumerate() {
                assert!(p.r <= p.a && p.g <= p.a && p.b <= p.a, "{orb:?} at {i}: {p:?}");
                let (x, y) = (i % 84, i / 84);
                if x == 0 || y == 0 || x == 83 || y == 83 {
                    assert!(p.a < 8, "{orb:?} at {x} {y}: {p:?}");
                }
            }
        }
        assert_eq!(paint(&STILL, 0).width(), 0);
    }
}
