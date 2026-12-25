//! The background is water. Whatever touches it sends out ripples, and a pebble
//! skips over it on the way to the next song. Between them nothing is painted.

use slint::{Rgba8Pixel, SharedPixelBuffer};

/// When the skipping pebble touches the water, in seconds. The sound of it in
/// src/chime.rs follows these times.
pub const TOUCHES: [f32; 5] = [0.0, 0.17, 0.30, 0.40, 0.47];
/// How far it has come by then, as a share of its way.
const WAY: [f32; 5] = [0.0, 0.36, 0.64, 0.85, 1.0];
/// Ripples are seen from the side, so they are flat. Also in ui/main.slint.
pub const FLAT: f32 = 0.42;
/// How long a ripple lasts in seconds. Also in ui/main.slint.
pub const LASTS: f32 = 1.3;

/// A place where something touches the water, in the units of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Touch {
    pub at: [f32; 2],
    /// How wide the ripple gets.
    pub width: f32,
    /// How clear it is, from 0 to 1.
    pub strength: f32,
    /// In seconds from now.
    pub delay: f32,
    /// Where the pebble goes from here and how long that takes.
    pub next: Option<([f32; 2], f32)>,
}

/// The pebble's way from here. It gets away from the viewer, so that everything
/// about it becomes smaller.
pub fn skip(from: [f32; 2], way: [f32; 2]) -> Vec<Touch> {
    let place = |i: usize| [from[0] + way[0] * WAY[i], from[1] + way[1] * WAY[i]];
    let touch = |i: usize| Touch {
        at: place(i),
        width: 210.0 * (1.0 - 0.55 * WAY[i]),
        strength: 0.95 - 0.45 * WAY[i],
        delay: TOUCHES[i],
        next: (i + 1 < TOUCHES.len()).then(|| (place(i + 1), TOUCHES[i + 1] - TOUCHES[i])),
    };
    (0..TOUCHES.len()).map(touch).collect()
}

/// A ripple of this age from 0 to 1, with premultiplied colors: light on the
/// side of a wave that faces up, dark on the other.
pub fn paint(age: f32, width: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let height = (width as f32 * FLAT).round() as u32;
    let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    if !(0.0..1.0).contains(&age) {
        return picture;
    }
    // Fast at first, and gone before it reaches the edge.
    let front = 0.86 * (1.0 - (1.0 - age).powi(2));
    let clear = (1.0 - age).powf(1.4) * (age / 0.06).min(1.0);
    let length = 0.05 + 0.05 * age;
    for (i, to) in picture.make_mut_slice().iter_mut().enumerate() {
        let x = ((i as u32 % width) as f32 + 0.5) / width as f32 * 2.0 - 1.0;
        let y = ((i as u32 / width) as f32 + 0.5) / height as f32 * 2.0 - 1.0;
        let r = x.hypot(y);
        // In waves behind the first one. Farther away the water is still.
        let behind = (front - r) / length;
        if !(-1.0..4.0).contains(&behind) {
            continue;
        }
        let wave = (behind * std::f32::consts::PI).cos() * (-(behind - 0.2).powi(2) / 2.2).exp();
        // The far side of the ring faces the light.
        let light = if r > 0.0 { 0.78 - 0.22 * y / r } else { 0.78 };
        let edge = ((1.0 - r) / 0.12).clamp(0.0, 1.0);
        let strength = wave * clear * edge;
        *to = if strength > 0.0 {
            let c = (strength * light * 0.62 * 255.0) as u8;
            Rgba8Pixel { r: c, g: c, b: c, a: c }
        } else {
            Rgba8Pixel { r: 0, g: 0, b: 0, a: (-strength * 0.40 * 255.0) as u8 }
        };
    }
    picture
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ripple_spreads_and_is_gone_at_the_end() {
        let reach = |age: f32| {
            let picture = paint(age, 200);
            let row = &picture.as_slice()[200 * 42..][..200];
            row.iter().position(|p| p.a > 6).map(|x| 100 - x)
        };
        assert!(reach(0.1) < reach(0.3) && reach(0.3) < reach(0.6));
        for age in [0.0, 1.0, 1.7, -0.1] {
            assert!(paint(age, 200).as_slice().iter().all(|p| p.a == 0), "{age}");
        }
        for age in [0.05, 0.3, 0.6, 0.9, 0.98] {
            let picture = paint(age, 200);
            for (i, p) in picture.as_slice().iter().enumerate() {
                assert!(p.r <= p.a);
                let (x, y) = (i % 200, i / 200);
                assert!(p.a < 6 || (x > 0 && y > 0 && x < 199 && y < 83), "{age}: cut off at {x} {y}");
            }
        }
        assert_eq!(paint(0.5, 0).width(), 0);
    }

    #[test]
    fn the_pebble_gets_from_touch_to_touch() {
        let touches = skip([100.0, 500.0], [400.0, -200.0]);
        for pair in touches.windows(2) {
            let (to, time) = pair[0].next.unwrap();
            assert_eq!(to, pair[1].at);
            assert!((pair[0].delay + time - pair[1].delay).abs() < 1e-6);
            assert!(pair[1].width < pair[0].width);
        }
        assert!(touches[4].next.is_none() && touches[4].at == [500.0, 300.0]);
    }
}
