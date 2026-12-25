//! The light that runs through a line of lyrics while it is sung.

use crate::lyrics::Line;
use slint::{Color, StyledText};

/// How long somebody sings at a letter if the song does not tell, and the
/// limits of what it can tell, in milliseconds.
const PACE: f32 = 75.0;
const FASTEST: f32 = 35.0;
const SLOWEST: f32 = 260.0;
/// Lines are not sung at the same pace, so the light may take a bit longer.
const EASE: f32 = 1.25;
/// Where nobody sings, the light fills the dots until somebody does.
pub const DOTS: &str = "\u{2022} \u{2022} \u{2022}";
/// How many letters the edge of the light is wide.
const EDGE: f32 = 7.0;
/// An introduction longer than this gets dots of its own.
const INTRODUCTION: u64 = 3500;

/// The lines on the screen, and what is needed to follow them.
#[derive(Default)]
pub struct Song {
    lines: Vec<Line>,
    pace: f32,
}

fn letters(line: &Line) -> usize {
    if line.text.is_empty() {
        DOTS.chars().count()
    } else {
        line.text.chars().count()
    }
}

impl Song {
    pub fn new(mut lines: Vec<Line>, synced: bool) -> Self {
        if synced && lines.first().is_some_and(|l| l.at_ms > INTRODUCTION && !l.text.is_empty()) {
            lines.insert(0, Line::default());
        }
        // Between two lines there may be a pause, so the usual pace is that of
        // the line in the middle, and pauses only make some of them slower.
        let mut paces: Vec<f32> = lines
            .windows(2)
            .filter(|w| w[0].text.chars().count() > 3 && w[1].at_ms > w[0].at_ms)
            .map(|w| (w[1].at_ms - w[0].at_ms) as f32 / letters(&w[0]) as f32)
            .collect();
        paces.sort_by(f32::total_cmp);
        let pace = paces.get(paces.len() / 2).map_or(PACE, |pace| pace.clamp(FASTEST, SLOWEST));
        Self { lines, pace }
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// How many letters of this line have been sung, from 0 to all of them.
    pub fn sung(&self, index: usize, position_ms: u64) -> f32 {
        let Some(line) = self.lines.get(index) else { return 0.0 };
        let all = letters(line) as f32;
        let next = self.lines.get(index + 1).map(|l| l.at_ms);
        let since = |at: u64| position_ms.saturating_sub(at) as f32;
        let gap = next.map(|next| next.saturating_sub(line.at_ms) as f32);
        // Dots fill the whole time.
        if line.text.is_empty() {
            return gap.map_or(all, |gap| all * (since(line.at_ms) / gap.max(1.0)).min(1.0));
        }
        let usual = all * self.pace * EASE;
        let guess = gap.map_or(usual, |gap| usual.min(gap * 0.94)).max(1.0);
        if line.words.is_empty() {
            return all * (since(line.at_ms) / guess).min(1.0);
        }
        // The song says when each word is sung: go from one to the next.
        let mut from = (line.at_ms, 0.0);
        for (at, letter) in line.words.iter().map(|w| (w.0, w.1 as f32)) {
            if at > position_ms {
                let length = at.saturating_sub(from.0).max(1) as f32;
                return from.1 + (letter - from.1) * (since(from.0) / length).min(1.0);
            }
            from = (at, letter);
        }
        let rest = (all - from.1) * self.pace * EASE;
        let end = next.map_or(rest, |next| rest.min(next.saturating_sub(from.0) as f32)).max(1.0);
        from.1 + (all - from.1) * (since(from.0) / end).min(1.0)
    }
}

fn mix(a: Color, b: Color, share: f32) -> Color {
    // Slint mixes the other way around, and keeps the alpha apart.
    b.mix(&a, share)
}

/// The line as text whose letters have different colors: those that have been
/// sung, those that have not, and the light between them.
pub fn paint(text: &str, sung: f32, bright: Color, dim: Color, light: Color) -> StyledText {
    let text = if text.is_empty() { DOTS } else { text };
    let count = text.chars().count() as f32;
    // So that the light comes in from outside and leaves completely.
    let front = sung / count.max(1.0) * (count + EDGE);
    let color = |i: usize| {
        let behind = ((front - i as f32) / EDGE).clamp(0.0, 1.0);
        let shine = (1.0 - (2.0 * behind - 1.0).abs()).powf(0.7);
        // Steps, so that neighbors can share a color.
        let step = |share: f32| (share * 16.0).round() / 16.0;
        mix(mix(dim, bright, step(behind)), light, step(shine) * 0.9)
    };
    let mut marked = String::with_capacity(text.len() * 2 + 200);
    let mut last = None;
    for (i, letter) in text.chars().enumerate() {
        let color = color(i);
        if last != Some(color) {
            if last.is_some() {
                marked.push_str("</font>");
            }
            let c = color.to_argb_u8();
            marked.push_str(&format!("<font color=\"#{:02x}{:02x}{:02x}{:02x}\">", c.red, c.green, c.blue, c.alpha));
            last = Some(color);
        }
        // The words of a song must not become markup.
        if letter.is_ascii_punctuation() {
            marked.push('\\');
        }
        marked.push(if letter.is_control() { ' ' } else { letter });
    }
    if last.is_some() {
        marked.push_str("</font>");
    }
    StyledText::from_markdown(&format!("**{marked}**")).unwrap_or_else(|_| StyledText::from_plain_text(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(at_ms: u64, text: &str) -> Line {
        Line { at_ms, text: text.into(), words: Vec::new() }
    }

    #[test]
    fn light_reaches_the_end_before_the_next_line_and_never_goes_back() {
        let lines =
            vec![line(1000, "ten letter"), line(2000, "ten letter"), line(3000, "ten letter"), line(20_000, "last")];
        let song = Song::new(lines, true);
        assert_eq!(song.sung(0, 500), 0.0);
        assert_eq!(song.sung(0, 1970), 10.0);
        // A pause after a line does not make the light crawl.
        assert_eq!(song.sung(2, 4500), 10.0);
        assert!(song.sung(2, 3400) < 5.0);
        let mut last = 0.0;
        for at in 3000..5000 {
            let sung = song.sung(2, at);
            assert!(sung >= last && sung <= 10.0);
            last = sung;
        }
        assert_eq!(song.sung(3, 90_000), 4.0);
        assert_eq!(song.sung(9, 0), 0.0);
    }

    #[test]
    fn words_with_times_are_followed_exactly() {
        let words = vec![(1000, 0), (1500, 4), (4000, 8)];
        let song = Song::new(vec![Line { at_ms: 1000, text: "one two six".into(), words }, line(5000, "next")], true);
        assert_eq!(song.sung(0, 1250), 2.0);
        assert_eq!(song.sung(0, 1500), 4.0);
        assert_eq!(song.sung(0, 2750), 6.0);
        assert_eq!(song.sung(0, 5000), 11.0);
    }

    #[test]
    fn long_introductions_get_dots() {
        let song = Song::new(vec![line(8000, "first")], true);
        assert_eq!((song.lines().len(), song.sung(0, 4000)), (2, 2.5));
        assert_eq!(Song::new(vec![line(2000, "first")], true).lines().len(), 1);
        assert_eq!(Song::new(vec![line(8000, "first")], false).lines().len(), 1);
    }

    #[test]
    fn no_text_becomes_markup() {
        let (white, gray, red) =
            (Color::from_rgb_u8(255, 255, 255), Color::from_argb_u8(140, 255, 255, 255), Color::from_rgb_u8(255, 0, 0));
        let texts = [
            "1. *one* _two_",
            "# <b>x</b> & &amp; {} {0} \\ `c`",
            "- [a](http://b.c) ![d](e)",
            "> \u{416}\u{430} \u{65e5}\u{672c} ***",
            "http://a.b/c?d=e",
        ];
        for text in texts {
            for sung in [0.0, 3.0, 100.0] {
                let shown = format!("{:?}", paint(text, sung, white, gray, red));
                // What Debug writes contains the text as it will be shown.
                assert!(shown.contains(&format!("{text:?}")), "{text} became {shown}");
                assert!(!shown.contains("Link") && shown.contains("Color"), "{text} became {shown}");
            }
        }
    }
}
