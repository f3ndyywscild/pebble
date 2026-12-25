//! The words of songs. Pebble takes them from the user's own file if it has
//! any, and otherwise from lrclib.net, a free collection that anybody can add
//! to. That server never gets anything but a song's title, artist and length.

use crate::api;
use crate::files;
use crate::soloist::State;
use serde_json::Value;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SERVER: &str = "https://lrclib.net/api/";
/// The server asks programs to say who they are.
const PROGRAM: &str = concat!("Pebble/", env!("CARGO_PKG_VERSION"));
const TIMEOUT: Duration = Duration::from_secs(10);
/// How long the server is left alone if it is busy and does not say for how long.
const PAUSE: u64 = 30;
const LONGEST_PAUSE: u64 = 3600;
/// Further apart, two songs of the same name are not the same recording.
const TOLERANCE: f64 = 2.5;
/// How many answers of the server are remembered until Pebble ends.
const REMEMBERED: usize = 50;
/// No song has more. Damaged or malicious texts must not fill the window.
const MAX_LINES: usize = 1000;
const MAX_LINE: usize = 400;
const MAX_ANSWER: u64 = 4 << 20;
/// What stands between several artists.
const BETWEEN: [&str; 9] = [",", "&", "/", ";", "(", " feat", " ft", " and ", " x "];
/// Notes about the song that can stand in front of the words.
const NOTES: [&str; 13] = ["ar", "ti", "al", "au", "lr", "by", "re", "ve", "tool", "length", "la", "id", "#"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub at_ms: u64,
    /// Empty where nobody sings.
    pub text: String,
    /// When a word is sung, and how many letters stand before it. Few songs
    /// have this.
    pub words: Vec<(u64, usize)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    /// The lines say when they are sung.
    pub synced: bool,
    /// They come from lrclib.net, not from the user's file.
    pub online: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Words(Lyrics),
    Instrumental,
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Problem {
    Unreachable,
    Busy,
    /// Another song came up meanwhile.
    Unwanted,
}

/// Reads lyrics with or without times, which are written like [01:23.45].
pub fn parse(text: &str) -> Lyrics {
    let (mut timed, mut plain) = (Vec::new(), Vec::<Line>::new());
    let mut offset = 0;
    for line in text.trim_start_matches('\u{feff}').lines() {
        if timed.len().max(plain.len()) >= MAX_LINES {
            break;
        }
        let mut rest = line.trim();
        let mut times = Vec::new();
        let mut note = false;
        while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            if let Some(time) = time(tag) {
                times.push(time);
            } else if let Some((name, value)) = tag.split_once(':').filter(|_| times.is_empty()) {
                let name = name.trim().to_lowercase();
                if name == "offset" {
                    offset = value.trim().parse::<i64>().unwrap_or(0);
                } else if !NOTES.contains(&name.as_str()) {
                    break;
                }
                note = true;
            } else {
                break;
            }
            rest = after.trim_start();
        }
        let (text, mut words) = word_times(rest.trim());
        let text: String = text.trim_end().chars().take(MAX_LINE).collect();
        // In a line that is sung again, they only fit the first time.
        if times.len() != 1 || !words.is_sorted() {
            words.clear();
        }
        if times.is_empty() {
            // One empty line between verses is enough.
            let gap = text.is_empty() && plain.last().is_none_or(|l| l.text.is_empty());
            if !(gap || note && text.is_empty()) {
                plain.push(Line { text, ..Line::default() });
            }
        } else {
            let room = MAX_LINES - timed.len();
            timed.extend(times.into_iter().take(room).map(|at_ms| Line {
                at_ms,
                text: text.clone(),
                words: words.clone(),
            }));
        }
    }
    timed.sort_by_key(|l| l.at_ms);
    timed.dedup_by(|next, line| next.text.is_empty() && line.text.is_empty());
    let sung = timed.iter().any(|l| !l.text.is_empty());
    // Some texts carry the same time everywhere, which says nothing.
    let synced = sung && (timed.len() == 1 || timed.first().map(|l| l.at_ms) != timed.last().map(|l| l.at_ms));
    let mut lines = if sung { timed } else { plain };
    if synced {
        for line in &mut lines {
            // A positive offset means that the words come sooner.
            for at in std::iter::once(&mut line.at_ms).chain(line.words.iter_mut().map(|w| &mut w.0)) {
                *at = at.saturating_add_signed(offset.saturating_neg());
            }
        }
    } else {
        while lines.last().is_some_and(|l| l.text.is_empty()) {
            lines.pop();
        }
    }
    Lyrics { lines, synced, online: false }
}

/// Minutes, seconds and a fraction of any length, in milliseconds.
fn time(text: &str) -> Option<u64> {
    let (minutes, rest) = text.trim().split_once(':')?;
    let (seconds, fraction) = rest.split_once(['.', ':']).unwrap_or((rest, "0"));
    let digits = |t: &str| (1..=3).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit());
    if !(digits(minutes) && digits(seconds) && digits(fraction)) {
        return None;
    }
    let number = |t: &str| t.parse::<u64>().ok();
    Some((number(minutes)? * 60 + number(seconds)?) * 1000 + number(&format!("{fraction:0<3}"))?)
}

/// Some lines also say when each word is sung: <01:23.45>. Returns the text
/// without that, and the times with the number of letters before them.
fn word_times(line: &str) -> (String, Vec<(u64, usize)>) {
    let mut parts = line.split('<');
    let mut text = parts.next().unwrap_or_default().to_owned();
    let mut words = Vec::new();
    for part in parts {
        match part.split_once('>').and_then(|(inside, after)| Some((time(inside)?, after))) {
            Some((at, after)) => {
                words.push((at, text.chars().count()));
                text.push_str(if text.is_empty() { after.trim_start() } else { after });
            }
            None => {
                text.push('<');
                text.push_str(part);
            }
        }
    }
    (text, words)
}

/// The line that is sung at this time.
pub fn current(times: impl Iterator<Item = u64>, position_ms: u64) -> Option<usize> {
    times.take_while(|at| *at <= position_ms).count().checked_sub(1)
}

/// The words in or beside a file; those with times are better.
fn of_file(path: &Path) -> Option<Lyrics> {
    let mut found: Vec<_> = files::lyrics(path).iter().map(|t| parse(t)).filter(|l| !l.lines.is_empty()).collect();
    let best = found.iter().position(|l| l.synced).unwrap_or(0);
    (!found.is_empty()).then(|| found.swap_remove(best))
}

/// Letters and digits only, so that spelling matters less.
fn plain(text: &str) -> String {
    let plain: String = text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    if plain.is_empty() {
        text.trim().to_lowercase()
    } else {
        plain
    }
}

/// The title without what is only said about the recording, such as
/// "- Remastered 2011" or "(feat. Somebody)".
fn bare(title: &str) -> &str {
    let end = [" - ", " (", " ["].iter().filter_map(|mark| title.find(mark)).min().unwrap_or(title.len());
    match title[..end].trim() {
        "" => title,
        bare => bare,
    }
}

/// The first of the artists in the tag of a file, where all are one text.
fn first_of(names: &str) -> &str {
    // Keeps every letter at its place, unlike to_lowercase().
    let low = names.to_ascii_lowercase();
    let end = BETWEEN.iter().filter_map(|mark| low.find(mark)).min().unwrap_or(names.len());
    match names[..end].trim() {
        "" => names,
        first => first,
    }
}

/// The artist is one of those named here.
fn is_by(names: &str, artist: &str) -> bool {
    let names = names.to_lowercase();
    let mut parts = vec![names.as_str()];
    for mark in BETWEEN {
        parts = parts.into_iter().flat_map(|part| part.split(mark)).collect();
    }
    let artist = plain(artist);
    plain(&names) == artist || parts.into_iter().any(|part| plain(part) == artist)
}

fn read(record: &Value) -> Found {
    if record["instrumental"].as_bool() == Some(true) {
        return Found::Instrumental;
    }
    let texts = [&record["syncedLyrics"], &record["plainLyrics"]];
    let mut lyrics = texts.into_iter().filter_map(Value::as_str).map(parse).filter(|l| !l.lines.is_empty());
    lyrics.next().map_or(Found::Nothing, |l| Found::Words(Lyrics { online: true, ..l }))
}

fn is_synced(found: &Found) -> bool {
    matches!(found, Found::Words(l) if l.synced)
}

pub struct Finder {
    agent: ureq::Agent,
    server: String,
    answers: Mutex<VecDeque<(String, Found)>>,
    /// The server wants no requests before this.
    busy_until: Mutex<Option<Instant>>,
}

impl Finder {
    pub fn new() -> Self {
        Self::at(SERVER)
    }

    fn at(server: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent(PROGRAM)
            .build();
        Finder {
            agent: agent.into(),
            server: server.to_owned(),
            answers: Mutex::default(),
            busy_until: Mutex::default(),
        }
    }

    /// Finds the words of a song. Waits for the server, so it must not run on
    /// the window's thread.
    pub fn find(&self, song: &State, wanted: impl Fn() -> bool) -> Result<Found, Problem> {
        let path = files::path_of(&song.uri);
        if let Some(own) = path.and_then(of_file) {
            return Ok(Found::Words(own));
        }
        // Advertisements and podcasts have none. A file without tags only has
        // a file name, which is nobody's business.
        let known = path.is_some() || song.uri.starts_with("spotify:track:");
        if !known || song.title.trim().is_empty() || song.artist.trim().is_empty() {
            return Ok(Found::Nothing);
        }
        if let Some((_, found)) = self.answers.lock().unwrap().iter().find(|(uri, _)| *uri == song.uri) {
            return Ok(found.clone());
        }
        let found = self.ask(song, wanted)?;
        let mut answers = self.answers.lock().unwrap();
        answers.push_back((song.uri.clone(), found.clone()));
        if answers.len() > REMEMBERED {
            answers.pop_front();
        }
        Ok(found)
    }

    pub fn forget(&self) {
        self.answers.lock().unwrap().clear();
    }

    /// First by the exact names, which the server likes best, then by a search.
    fn ask(&self, song: &State, wanted: impl Fn() -> bool) -> Result<Found, Problem> {
        let first = api::unpack(&song.people).into_iter().map(|a| a.name).find(|n| !n.trim().is_empty());
        let first = first.unwrap_or_else(|| first_of(&song.artist).to_owned());
        let mut names = vec![song.artist.as_str()];
        if first != song.artist {
            names.push(&first);
        }
        // The server takes whole seconds, and no songs longer than an hour.
        let seconds = song.duration_ms as f64 / 1000.0;
        let length = Some(seconds.round()).filter(|s| (1.0..=3600.0).contains(s)).map(|s| s.to_string());
        let mut found = Found::Nothing;
        for name in names {
            if !wanted() {
                return Err(Problem::Unwanted);
            }
            let mut query = vec![("track_name", song.title.as_str()), ("artist_name", name)];
            query.extend(length.as_deref().map(|l| ("duration", l)));
            found = self.get("get", &query)?.map_or(Found::Nothing, |record| read(&record));
            if found != Found::Nothing {
                break;
            }
        }
        if is_synced(&found) || found == Found::Instrumental {
            return Ok(found);
        }
        if !wanted() {
            return Err(Problem::Unwanted);
        }
        let query = [("track_name", bare(&song.title)), ("artist_name", first.as_str())];
        let others = match self.get("search", &query) {
            Ok(others) => others.unwrap_or_default(),
            // Words without times are still words.
            Err(_) if found != Found::Nothing => return Ok(found),
            Err(problem) => return Err(problem),
        };
        let title = plain(bare(&song.title));
        let same = |record: &&Value| {
            let text = |key: &str| record[key].as_str().unwrap_or_default().to_owned();
            let near = record["duration"].as_f64().is_some_and(|d| (d - seconds).abs() <= TOLERANCE);
            // Some files do not say how long they are.
            plain(bare(&text("trackName"))) == title
                && is_by(&text("artistName"), &first)
                && (near || song.duration_ms == 0)
        };
        let mut others: Vec<_> = others.as_array().into_iter().flatten().filter(same).map(read).collect();
        others.retain(|other| matches!(other, Found::Words(_)));
        let best = others.iter().position(is_synced);
        Ok(match (best, found) {
            (Some(best), _) => others.swap_remove(best),
            (None, Found::Nothing) if !others.is_empty() => others.swap_remove(0),
            (None, found) => found,
        })
    }

    /// Returns None if the server has no such song.
    fn get(&self, what: &str, query: &[(&str, &str)]) -> Result<Option<Value>, Problem> {
        if self.busy_until.lock().unwrap().is_some_and(|until| until > Instant::now()) {
            return Err(Problem::Busy);
        }
        let request = self.agent.get(format!("{}{what}", self.server)).query_pairs(query.iter().copied());
        let mut response = request.call().map_err(|_| Problem::Unreachable)?;
        match response.status().as_u16() {
            200 => {
                let body = response.body_mut().with_config().limit(MAX_ANSWER);
                let text = body.read_to_string().map_err(|_| Problem::Unreachable)?;
                serde_json::from_str(&text).map(Some).map_err(|_| Problem::Unreachable)
            }
            400 | 404 => Ok(None),
            429 | 503 => {
                let wait = response.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse().ok());
                let wait = Duration::from_secs(wait.unwrap_or(PAUSE).clamp(1, LONGEST_PAUSE));
                *self.busy_until.lock().unwrap() = Some(Instant::now() + wait);
                Err(Problem::Busy)
            }
            _ => Err(Problem::Unreachable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{mpsc, Arc};

    fn lines(lyrics: &Lyrics) -> Vec<(u64, &str)> {
        lyrics.lines.iter().map(|l| (l.at_ms, l.text.as_str())).collect()
    }

    #[test]
    fn reads_times() {
        assert_eq!(time("01:02.5"), Some(62_500));
        assert_eq!(time("01:02.05"), Some(62_050));
        assert_eq!(time("1:02.005"), Some(62_005));
        assert_eq!(time("00:07"), Some(7000));
        assert_eq!(time("00:07:25"), Some(7250));
        for wrong in ["", ":", "1:", "a:01", "-1:02", "00:01.", "00:01.1234", "ar:Somebody"] {
            assert_eq!(time(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn reads_synced_lyrics() {
        let text = "\u{feff}[ar:Somebody]\r\n[ti: A title]\r\n[00:10.00][00:30.00]Again and again\r\n\
                    [00:20.50] <00:20.50>Word <00:21.00>by word, 1 < 2\r\n[00:25.00]\r\n[00:26.00] \r\nno time\r\n";
        let lyrics = parse(text);
        assert!(lyrics.synced && !lyrics.online);
        let expected =
            [(10_000, "Again and again"), (20_500, "Word by word, 1 < 2"), (25_000, ""), (30_000, "Again and again")];
        assert_eq!(lines(&lyrics), expected);
        assert_eq!(lines(&parse("[offset:+500]\n[00:00.20]a\n[00:02.00]b")), [(0, "a"), (1500, "b")]);
        let odd = format!("[offset:{}]\n[00:01.00]a\n[00:02.00]b", i64::MIN);
        assert!(parse(&odd).synced);
        assert_eq!(lines(&parse("[offset:-500]\n[00:01.00]a\n[00:02.00]b")), [(1500, "a"), (2500, "b")]);
    }

    #[test]
    fn reads_the_times_of_words() {
        let words = |text| parse(text).lines[0].words.clone();
        let line = "[00:01.00] <00:01.00> \u{416}\u{430} <00:01.50>two <00:02.00>\n[00:03.00]b";
        assert_eq!(words(line), [(1000, 0), (1500, 3), (2000, 7)]);
        assert_eq!(parse(line).lines[0].text, "\u{416}\u{430} two");
        // An offset moves them as well.
        assert_eq!(words("[offset:-500]\n[00:01.00]<00:01.00>a <00:01.20>b\n[00:03.00]c"), [(1500, 0), (1700, 2)]);
        // Times that go back, or that belong to another line, say nothing.
        assert_eq!(words("[00:01.00]<00:02.00>a <00:01.00>b\n[00:03.00]c"), []);
        assert_eq!(words("[00:01.00][00:09.00]<00:01.00>a <00:02.00>b"), []);
    }

    #[test]
    fn reads_lyrics_without_times() {
        let lyrics = parse("\n\n[Verse 1: Somebody]\nПервая строка\n\n\n\n[Chorus]\n二行目\n\n");
        assert!(!lyrics.synced);
        let expected = ["[Verse 1: Somebody]", "Первая строка", "", "[Chorus]", "二行目"];
        assert_eq!(lyrics.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), expected);
        // The same time everywhere is none.
        assert!(!parse("[00:00.00]a\n[00:00.00]b").synced);
        for nothing in ["", " \n \n", "[ar:Somebody]", "[00:01.00]\n[00:02.00]"] {
            assert_eq!(parse(nothing).lines, [], "{nothing:?}");
        }
        let long = "a".repeat(5000);
        for text in
            [long.clone() + &"\nb".repeat(5000), "[00:01.00]".repeat(5000) + "[00:00.00]" + &long + "\n[00:02.00]b"]
        {
            let lines = parse(&text).lines;
            assert!(lines.len() == MAX_LINES && lines[0].text.len() == MAX_LINE);
        }
    }

    #[test]
    fn knows_the_current_line() {
        let at = |position| current([1000, 2000, 2000, 5000].into_iter(), position);
        assert_eq!(
            [at(0), at(999), at(1000), at(2000), at(4999), at(9000)],
            [None, None, Some(0), Some(2), Some(2), Some(3)]
        );
        assert_eq!(current(std::iter::empty(), 5), None);
    }

    #[test]
    fn leaves_out_what_is_said_about_a_recording() {
        assert_eq!(bare("Under the Desk - Remastered 2011"), "Under the Desk");
        assert_eq!(bare("Lamp (feat. Somebody) [Live]"), "Lamp");
        assert_eq!(bare("(I Can't Find My) Keys"), "(I Can't Find My) Keys");
        assert_eq!(plain("Don’t  Stop!"), plain("dont stop"));
        assert_ne!(plain("?!"), plain("..."));
    }

    #[test]
    fn tells_artists_apart() {
        for names in ["Ede", "ede feat. Okra", "Okra & Ede", "Okra/Ede", "Okra (with Mira), EDE"] {
            assert!(is_by(names, "Ede"), "{names}");
        }
        assert!(is_by("Sam & the Satellites", "Sam & The Satellites"));
        for names in ["Ede", "Ede Feat. Okra", "Ede; Okra", "Ede ft Мира"] {
            assert_eq!(first_of(names), "Ede");
        }
        assert_eq!([first_of("& Co"), first_of(""), first_of("İ, B")], ["& Co", "", "İ"]);
        for names in ["Ede Holm", "Medea", "", "The Ede"] {
            assert!(!is_by(names, "Ede"), "{names}");
        }
    }

    /// A server that gives these answers one after the other, and tells what it was asked.
    fn server(answers: Vec<(&'static str, Value)>) -> (Finder, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/api/", listener.local_addr().unwrap());
        let (sender, asked) = mpsc::channel();
        std::thread::spawn(move || {
            for (status, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                for line in BufReader::new(&stream).lines().map(Result::unwrap) {
                    if line.is_empty() {
                        break;
                    }
                    request.push(line);
                }
                sender.send(request.join("\n")).unwrap();
                let body = body.to_string();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (Finder::at(&address), asked)
    }

    fn song() -> State {
        State {
            uri: "spotify:track:1".into(),
            title: "Lamp & Desk - Remastered 2011".into(),
            artist: "Tyler, B".into(),
            people: "a1\tTyler\na2\tB".into(),
            duration_ms: 200_400,
            ..State::default()
        }
    }

    fn record(title: &str, artist: &str, seconds: f64, synced: Option<&str>, plain: Option<&str>) -> Value {
        json!({ "trackName": title, "artistName": artist, "duration": seconds, "instrumental": false,
                "syncedLyrics": synced, "plainLyrics": plain })
    }

    fn first_line(found: &Found) -> &str {
        match found {
            Found::Words(lyrics) => &lyrics.lines[0].text,
            _ => panic!("{found:?}"),
        }
    }

    #[test]
    fn asks_once_and_says_little() {
        let (finder, asked) = server(vec![("200 OK", record("x", "x", 200.0, Some("[00:01.00]a\n[00:02.00]b"), None))]);
        let found = finder.find(&song(), || true).unwrap();
        assert!(matches!(&found, Found::Words(l) if l.online && l.synced && l.lines.len() == 2));
        assert_eq!(finder.find(&song(), || true).unwrap(), found, "remembered");
        let request = asked.recv().unwrap();
        let (line, headers) = request.split_once('\n').unwrap();
        assert!(line.starts_with("GET /api/get?") && line.contains("duration=200 "), "{line}");
        assert!(line.contains("Lamp%20%26%20Desk"), "{line}");
        assert!(headers.to_lowercase().contains(&format!("user-agent: {}", PROGRAM.to_lowercase())));
        assert!(!headers.to_lowercase().contains("authorization") && !request.contains("spotify"));
        assert!(asked.recv().is_err(), "asked again");
    }

    #[test]
    fn searches_for_the_same_recording() {
        let hits = json!([
            record("Lamp & Desk", "Tyler", 230.0, Some("[00:01.00]other length\n[00:02.00]b"), None),
            record("Lamp", "Tyler", 200.0, Some("[00:01.00]other title\n[00:02.00]b"), None),
            record("Lamp & Desk", "Somebody", 200.0, Some("[00:01.00]other artist\n[00:02.00]b"), None),
            record("Lamp & Desk", "Tyler", 200.0, None, Some("no times")),
            record("lamp & desk (Live)", "Tyler feat. B", 202.0, Some("[00:01.00]right\n[00:02.00]b"), None),
        ]);
        let missing = || ("404 Not Found", json!({ "statusCode": 404 }));
        let (finder, asked) = server(vec![missing(), missing(), ("200 OK", hits)]);
        assert_eq!(first_line(&finder.find(&song(), || true).unwrap()), "right");
        let asked: Vec<_> = asked.iter().collect();
        assert!(asked[0].contains("artist_name=Tyler%2C%20B") && asked[1].contains("artist_name=Tyler&"));
        assert!(asked[2].starts_with("GET /api/search?track_name=Lamp%20%26%20Desk&artist_name=Tyler "));

        // Words without times are better than nothing, and than those of another song.
        let plain = record("x", "x", 200.0, None, Some("no times"));
        let (finder, _asked) = server(vec![("200 OK", plain), ("200 OK", json!([]))]);
        assert_eq!(first_line(&finder.find(&song(), || true).unwrap()), "no times");

        let plain = record("x", "x", 200.0, None, Some("no times"));
        let (finder, _asked) = server(vec![("200 OK", plain), ("503 Service Unavailable", json!({}))]);
        assert_eq!(first_line(&finder.find(&song(), || true).unwrap()), "no times");

        let (finder, _asked) = server(vec![missing(), missing(), ("200 OK", json!([]))]);
        assert_eq!(finder.find(&song(), || true), Ok(Found::Nothing));
        assert_eq!(finder.find(&song(), || true), Ok(Found::Nothing), "remembered");
    }

    #[test]
    fn looks_up_files_by_their_tags() {
        let hit = record("Lamp", "Ede", 200.0, Some("[00:01.00]right\n[00:02.00]b"), None);
        let missing = || ("404 Not Found", json!({}));
        let (finder, asked) = server(vec![missing(), missing(), ("200 OK", json!([hit]))]);
        let song = State {
            uri: "file:C:\\nowhere\\my secret folder\\01.mp3".into(),
            title: "Lamp".into(),
            artist: "Ede feat. Okra".into(),
            duration_ms: 200_000,
            ..State::default()
        };
        assert_eq!(first_line(&finder.find(&song, || true).unwrap()), "right");
        let asked: Vec<_> = asked.iter().collect();
        assert!(asked[0].contains("artist_name=Ede%20feat.%20Okra&") && asked[1].contains("artist_name=Ede&"));
        assert!(asked.iter().all(|a| !a.contains("secret") && !a.contains("mp3")));
    }

    #[test]
    fn leaves_a_busy_server_alone() {
        let (finder, asked) = server(vec![("429 Too Many Requests", json!({}))]);
        assert_eq!(finder.find(&song(), || true), Err(Problem::Busy));
        assert_eq!(finder.find(&song(), || true), Err(Problem::Busy));
        assert_eq!(asked.iter().count(), 1);
        // Problems are not remembered.
        let (finder, _asked) = server(vec![
            ("500 Internal Server Error", json!({})),
            ("200 OK", json!({ "instrumental": true, "syncedLyrics": null, "plainLyrics": null })),
        ]);
        assert_eq!(finder.find(&song(), || true), Err(Problem::Unreachable));
        assert_eq!(finder.find(&song(), || true), Ok(Found::Instrumental));
    }

    #[test]
    fn keeps_quiet_about_what_is_no_song() {
        let (finder, asked) = server(vec![]);
        let quiet = |uri: &str, title: &str, artist: &str| {
            let song = State { uri: uri.into(), title: title.into(), artist: artist.into(), ..State::default() };
            assert_eq!(finder.find(&song, || true), Ok(Found::Nothing), "{uri}");
        };
        quiet("spotify:episode:1", "Talk", "Somebody");
        quiet("spotify:ad:1", "Buy this", "Somebody");
        quiet("file:C:\\nowhere\\private name.mp3", "private name", "");
        assert_eq!(finder.find(&song(), || false), Err(Problem::Unwanted));
        assert!(asked.recv().is_err());
    }

    #[test]
    fn prefers_what_belongs_to_a_file() {
        let folder = std::env::temp_dir().join(format!("pebble-lyrics-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("Песня.wav");
        std::fs::write(&path, files::tests::silence()).unwrap();
        let song = State { uri: format!("{}{}", files::SCHEME, path.display()), ..State::default() };
        let finder = Arc::new(server(vec![]).0);
        assert_eq!(finder.find(&song, || true), Ok(Found::Nothing));
        let words = "[00:01.00]Строка\n[00:02.00]b";
        std::fs::write(folder.join("Песня.lrc"), words).unwrap();
        let found = finder.find(&song, || true).unwrap();
        assert!(first_line(&found) == "Строка" && matches!(found, Found::Words(l) if !l.online));
        // Windows' editor used to save texts like this.
        let wide: Vec<u8> = std::iter::once(0xfeff).chain(words.encode_utf16()).flat_map(u16::to_le_bytes).collect();
        std::fs::write(folder.join("Песня.lrc"), wide).unwrap();
        assert_eq!(first_line(&finder.find(&song, || true).unwrap()), "Строка");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
