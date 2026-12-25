//! The pebble jar: every song that is heard to its end drops a pebble in the
//! color of its cover. Only the colors are kept, and only on this computer.

use crate::soloist::State;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::path::PathBuf;

/// The oldest ones leave when there are more.
const MOST: usize = 600;
/// A song counts as heard when this much of it or less was left, in ms.
const REST: u64 = 2500;

/// The jar in a picture that is 1 wide and `TALL` high.
pub const TALL: f32 = 1.12;
/// The space for the pebbles: half its width, its top, its bottom, and how round
/// its lower corners are.
const HALF: f32 = 0.36;
const TOP: f32 = 0.20;
const BOTTOM: f32 = 1.05;
const CORNER: f32 = 0.16;
/// The glass around it.
const GLASS: f32 = 0.022;
/// Pebbles are a little flat.
const FLAT: f32 = 0.78;

type Color = [u8; 3];

/// A pebble at rest: its place and half its width.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stone {
    x: f32,
    y: f32,
    r: f32,
}

pub struct Jar {
    file: PathBuf,
    colors: Vec<Color>,
    stones: Vec<Stone>,
}

/// Whether the song of the old state was heard to its end when the new one came.
pub fn finished(old: &State, new: &State, now_ms: u64) -> bool {
    if !old.playing || old.uri.is_empty() || old.duration_ms == 0 {
        return false;
    }
    let left = |state: &State| state.duration_ms.saturating_sub(state.position_now(now_ms));
    // Another song, the same from its start, or the end of the last one.
    let over = new.uri != old.uri || new.position_now(now_ms) < REST || (!new.playing && left(new) < 500);
    left(old) <= REST && over
}

/// A number from 0 to 1 that is always the same for the same pebble.
fn chance(n: usize, what: u32) -> f32 {
    let mut x = (n as u32).wrapping_mul(0x9E37_79B9) ^ what.wrapping_mul(0x85EB_CA6B);
    x = (x ^ (x >> 15)).wrapping_mul(0x2C1B_3C6D);
    x = (x ^ (x >> 12)).wrapping_mul(0x297A_2D39);
    ((x ^ (x >> 15)) >> 8) as f32 / 0x0100_0000 as f32
}

/// Drops the pebbles into the jar one after another. They get smaller when there
/// are many, in steps, so that they usually keep their places.
fn settle(count: usize) -> Vec<Stone> {
    let mut room = 50.0f32;
    while room < count as f32 {
        room *= 1.35;
    }
    // Lengths are upright here, so that round shapes meet, and flat in the picture.
    let floor = BOTTOM / FLAT;
    let space = 2.0 * HALF * (BOTTOM - TOP) / FLAT;
    let usual = (space * 0.60 / room / std::f32::consts::PI).sqrt();
    let mut stones: Vec<Stone> = Vec::with_capacity(count);
    for n in 0..count {
        let r = usual * (0.80 + 0.40 * chance(n, 1));
        let rest = |x: f32| {
            let corner = CORNER.max(r);
            let beside = (x.abs() - (HALF - corner)).max(0.0);
            let inner = corner - r;
            let ground = floor - corner + (inner * inner - beside * beside).max(0.0).sqrt();
            let on = stones.iter().filter_map(|s| {
                let (dx, reach) = (x - s.x, r + s.r);
                (dx.abs() < reach).then(|| s.y - (reach * reach - dx * dx).sqrt())
            });
            on.fold(ground, f32::min)
        };
        let places = (0..28).map(|i| {
            let share = (i as f32 + chance(n, 2 + i)) / 28.0;
            let x = (share * 2.0 - 1.0) * (HALF - r);
            (x, rest(x))
        });
        let (x, y) = places.fold((0.0, f32::MIN), |best, at| if at.1 > best.1 { at } else { best });
        stones.push(Stone { x, y, r });
    }
    stones.iter().map(|s| Stone { y: s.y * FLAT, ..*s }).collect()
}

impl Jar {
    pub fn load(file: PathBuf) -> Self {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let color = |line: &str| {
            let [_, r, g, b] = u32::from_str_radix(line.trim(), 16).ok()?.to_be_bytes();
            Some([r, g, b])
        };
        let mut colors: Vec<Color> = text.lines().filter_map(color).collect();
        colors.drain(..colors.len().saturating_sub(MOST));
        let stones = settle(colors.len());
        Jar { file, colors, stones }
    }

    pub fn is_empty(&self) -> bool {
        self.colors.is_empty()
    }

    pub fn add(&mut self, color: Color) {
        self.colors.push(color);
        if self.colors.len() > MOST {
            self.colors.remove(0);
        }
        self.stones = settle(self.colors.len());
        let lines: String = self.colors.iter().map(|[r, g, b]| format!("{r:02x}{g:02x}{b:02x}\n")).collect();
        // Without the file the jar is only full until Pebble ends.
        let _ = std::fs::write(&self.file, lines);
    }

    pub fn forget(&mut self) -> Result<(), String> {
        self.colors.clear();
        self.stones.clear();
        match std::fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    /// The jar with premultiplied colors. `fallen` goes from 0 to 1 while the
    /// newest pebble falls into it. The glass has the color of the text.
    pub fn paint(&self, fallen: f32, glass: Color, width: u32) -> SharedPixelBuffer<Rgba8Pixel> {
        let height = (width as f32 * TALL).round() as u32;
        let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
        if width == 0 {
            return picture;
        }
        let pixel = 1.0 / width as f32;
        let mut layer = vec![[0f32; 4]; (width * height) as usize];
        let mut over = |i: usize, color: [f32; 3], share: f32| {
            let to = &mut layer[i];
            for c in 0..3 {
                to[c] = color[c] * share + to[c] * (1.0 - share);
            }
            to[3] = share + to[3] * (1.0 - share);
        };
        for (n, (stone, color)) in self.stones.iter().zip(&self.colors).enumerate() {
            let mut stone = *stone;
            if n + 1 == self.stones.len() {
                // Falls faster and faster from above the jar.
                let from = -stone.r;
                stone.y = from + (stone.y - from) * fallen.clamp(0.0, 1.0).powi(2);
            }
            let (r, tall) = (stone.r * 0.97, stone.r * 0.97 * FLAT);
            let shade = 0.80 + 0.20 * chance(n, 40);
            let own = color.map(|c| c as f32 / 255.0 * shade);
            let rows = |y: f32| ((y / pixel).max(0.0) as u32).min(height);
            let columns = |x: f32| (((x + 0.5) / pixel).max(0.0) as u32).min(width);
            for py in rows(stone.y - tall)..rows(stone.y + tall + pixel) {
                for px in columns(stone.x - r)..columns(stone.x + r + pixel) {
                    let x = ((px as f32 + 0.5) * pixel - 0.5 - stone.x) / r;
                    let y = ((py as f32 + 0.5) * pixel - stone.y) / tall;
                    let far = x.hypot(y);
                    let covered = ((1.0 - far) * tall / pixel + 0.5).clamp(0.0, 1.0);
                    if covered <= 0.0 {
                        continue;
                    }
                    // Lit from above, darker towards the edge and below.
                    let dark = (1.0 - 0.30 * far.powi(3) - 0.22 * y.max(0.0)).max(0.0);
                    let near = (1.0 - ((x + 0.25) / 0.65).powi(2) - ((y + 0.48) / 0.38).powi(2)).max(0.0);
                    let color = own.map(|c| (c * dark + (1.0 - c * dark) * near * 0.42).min(1.0));
                    over((py * width + px) as usize, color, covered);
                }
            }
        }
        let glass = glass.map(|c| c as f32 / 255.0);
        for i in 0..(width * height) as usize {
            let x = ((i as u32 % width) as f32 + 0.5) * pixel - 0.5;
            let y = ((i as u32 / width) as f32 + 0.5) * pixel;
            let away = outside(x, y);
            // The wall, brighter on the inside of the light.
            let wall = ((GLASS / 2.0 - (away - GLASS / 2.0).abs()) / pixel + 0.5).clamp(0.0, 1.0);
            let inside = (-away / pixel + 0.5).clamp(0.0, 1.0);
            over(i, glass, inside * 0.05);
            over(i, glass, wall * (0.34 + 0.20 * (-x / HALF).clamp(0.0, 1.0)));
            // A long reflection on the left.
            let shine = (1.0 - ((x + HALF * 0.80) / 0.022).powi(2)).max(0.0);
            let along = ((y - TOP - 0.08) / 0.10).clamp(0.0, 1.0) * ((BOTTOM - 0.20 - y) / 0.25).clamp(0.0, 1.0);
            over(i, [1.0; 3], shine * along * 0.30);
        }
        for (to, from) in picture.make_mut_slice().iter_mut().zip(&layer) {
            let [r, g, b, a] = from.map(|c| (c * 255.0).round() as u8);
            *to = Rgba8Pixel { r, g, b, a };
        }
        picture
    }
}

/// Distance to the inside of the jar: a body with a narrower neck and a rim.
fn outside(x: f32, y: f32) -> f32 {
    let block = |half: f32, top: f32, bottom: f32, round: f32| {
        let dx = x.abs() - (half - round);
        let dy = (y - (top + bottom) / 2.0).abs() - ((bottom - top) / 2.0 - round);
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - round
    };
    let body = block(HALF, TOP - 0.05, BOTTOM, CORNER);
    let neck = block(HALF - 0.07, 0.07, TOP + 0.1, 0.02);
    let rim = block(HALF - 0.045, 0.045, 0.085, 0.02);
    body.min(neck).min(rim)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pebbles_lie_in_the_jar_and_not_in_each_other() {
        for count in [1, 7, 50, 51, 300, MOST] {
            let stones = settle(count);
            assert_eq!(stones.len(), count);
            for (i, a) in stones.iter().enumerate() {
                assert!(a.x.abs() + a.r <= HALF + 1e-4, "{count}: {a:?}");
                assert!(a.y + a.r * FLAT <= BOTTOM + 1e-3 && a.y - a.r * FLAT >= 0.10, "{count}: {a:?}");
                for b in &stones[..i] {
                    let far = (a.x - b.x).hypot((a.y - b.y) / FLAT);
                    assert!(far >= a.r + b.r - 1e-3, "{count}: {a:?} {b:?}");
                }
            }
        }
        assert_eq!(settle(20), settle(30)[..20], "one more moves no other");
    }

    #[test]
    fn only_songs_heard_to_the_end_count() {
        let song = |uri: &str, position_ms: u64, playing: bool| State {
            uri: uri.into(),
            position_ms,
            playing,
            duration_ms: 100_000,
            speed: if playing { 1.0 } else { 0.0 },
            ..State::default()
        };
        let old = song("a", 99_000, true);
        assert!(finished(&old, &song("b", 0, true), 0));
        assert!(finished(&old, &song("a", 0, true), 0), "again from the start");
        assert!(finished(&old, &song("a", 100_000, false), 0), "the last song");
        assert!(!finished(&old, &song("a", 99_200, true), 0), "still playing");
        assert!(!finished(&old, &song("a", 98_500, false), 0), "paused shortly before");
        assert!(!finished(&song("a", 50_000, true), &song("b", 0, true), 0), "skipped");
        assert!(finished(&song("a", 50_000, true), &song("b", 0, true), 49_000), "time went on");
        assert!(!finished(&song("a", 100_000, false), &song("b", 0, true), 0), "counted already");
        assert!(!finished(&State::default(), &song("b", 0, true), 0));
    }

    #[test]
    fn keeps_only_colors() {
        let file = std::env::temp_dir().join(format!("pebble-jar-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut jar = Jar::load(file.clone());
        assert!(jar.is_empty());
        jar.add([255, 0, 16]);
        jar.add([1, 2, 3]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "ff0010\n010203\n");
        std::fs::write(&file, "ff0010\nnonsense\n\n010203").unwrap();
        assert_eq!(Jar::load(file.clone()).colors, [[255, 0, 16], [1, 2, 3]]);
        jar.forget().unwrap();
        jar.forget().unwrap();
        assert!(!file.exists() && jar.is_empty());
        std::fs::write(&file, "010203\n".to_owned() + &"090909\n".repeat(MOST + 5)).unwrap();
        let mut jar = Jar::load(file.clone());
        assert_eq!(jar.colors, [[9; 3]; MOST]);
        jar.add([1, 2, 3]);
        assert_eq!((jar.colors.len(), jar.colors[MOST - 1]), (MOST, [1, 2, 3]));
        jar.forget().unwrap();
    }

    #[test]
    fn the_newest_pebble_falls() {
        let mut jar = Jar { file: PathBuf::from("no such folder/jar.txt"), colors: Vec::new(), stones: Vec::new() };
        jar.add([255, 0, 0]);
        let red = |fallen: f32| {
            let picture = jar.paint(fallen, [255; 3], 200);
            assert!(picture.as_slice().iter().all(|p| p.r <= p.a && p.g <= p.a && p.b <= p.a));
            picture.as_slice().iter().position(|p| p.r > 150 && p.g < 90).map(|i| i / 200)
        };
        assert!(red(0.0).is_none() && red(0.6) < red(1.0) && red(1.0).is_some_and(|row| row > 150));
        assert_eq!(jar.paint(1.0, [255; 3], 0).width(), 0);
    }
}
