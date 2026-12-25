//! Paints the sign of the play button, which melts from playing to paused. It is
//! painted anew for every step of its motion, which is cheap because it is small.

use slint::{Color, Rgba8Pixel, SharedPixelBuffer};

type Point = [f32; 2];

/// The sign has two halves, so that the play sign can split into two bars.
/// The picture goes from -0.5 to 0.5 each way.
const PLAY: [[Point; 4]; 2] = [
    [[-0.15, -0.20], [0.04, -0.10], [0.04, 0.10], [-0.15, 0.20]],
    [[0.03, -0.105], [0.23, 0.0], [0.23, 0.0], [0.03, 0.105]],
];
const PAUSE: [[Point; 4]; 2] = [
    [[-0.155, -0.18], [-0.075, -0.18], [-0.075, 0.18], [-0.155, 0.18]],
    [[0.075, -0.18], [0.155, -0.18], [0.155, 0.18], [0.075, 0.18]],
];
/// How round the corners of the sign are.
const ROUND: f32 = 0.032;
/// How much smaller the sign gets when it is pressed.
const GIVES: f32 = 0.16;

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

/// A square picture of the sign with premultiplied colors. `paused` goes from 0
/// for the play sign to 1 for the pause sign, `press` from 0 to 1 and below 0
/// while the button springs back.
pub fn paint(paused: f32, press: f32, color: Color, size: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(size, size);
    let share = paused.clamp(0.0, 1.0);
    let halves: [[Point; 4]; 2] = std::array::from_fn(|half| {
        std::array::from_fn(|i| {
            std::array::from_fn(|c| PLAY[half][i][c] + (PAUSE[half][i][c] - PLAY[half][i][c]) * share)
        })
    });
    let pixel = 1.0 / (size as f32 * (1.0 - GIVES * press));
    let place = |at: u32| (at as f32 + 0.5 - size as f32 / 2.0) * pixel;
    for (i, to) in picture.make_mut_slice().iter_mut().enumerate() {
        let p = [place(i as u32 % size), place(i as u32 / size)];
        let away = halves.iter().map(|half| distance(p, half)).fold(f32::MAX, f32::min) - ROUND;
        let covered = (0.5 - away / pixel).clamp(0.0, 1.0) * color.alpha() as f32 / 255.0;
        let part = |c: u8| (c as f32 * covered).round() as u8;
        *to = Rgba8Pixel { r: part(color.red()), g: part(color.green()), b: part(color.blue()), a: part(255) };
    }
    picture
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Color = Color::from_rgb_u8(255, 255, 255);

    fn at(picture: &SharedPixelBuffer<Rgba8Pixel>, x: f32, y: f32) -> u8 {
        let size = picture.width() as f32;
        picture.as_slice()[(((y + 0.5) * size) as u32 * picture.width() + ((x + 0.5) * size) as u32) as usize].a
    }

    #[test]
    fn the_sign_changes_from_play_to_pause() {
        let (play, pause) = (paint(0.0, 0.0, WHITE, 160), paint(1.0, 0.0, WHITE, 160));
        assert!(at(&play, 0.0, 0.0) == 255 && at(&pause, 0.0, 0.0) == 0, "a gap between the bars");
        assert!(at(&pause, 0.115, 0.0) == 255 && at(&pause, -0.115, 0.0) == 255);
        assert!(at(&play, 0.13, 0.17) == 0 && at(&pause, 0.13, 0.17) == 255);
        // The halves of the play sign leave no line between them.
        assert!((-8..=8).all(|y| at(&play, 0.035, y as f32 / 100.0) == 255));
    }

    #[test]
    fn nothing_is_cut_off_at_the_edge_and_colors_are_premultiplied() {
        for (paused, press) in [(0.0, 0.0), (0.5, 1.0), (1.0, -0.6), (0.0, -0.6)] {
            let picture = paint(paused, press, Color::from_argb_u8(200, 23, 21, 28), 84);
            for (i, p) in picture.as_slice().iter().enumerate() {
                assert!(p.r <= p.a && p.g <= p.a && p.b <= p.a && p.a <= 200, "{paused} {press} at {i}: {p:?}");
                let (x, y) = (i % 84, i / 84);
                assert!(p.a == 0 || (x > 0 && y > 0 && x < 83 && y < 83), "{paused} {press} at {x} {y}: {p:?}");
            }
        }
        assert_eq!(paint(0.0, 0.0, WHITE, 0).width(), 0);
    }
}
