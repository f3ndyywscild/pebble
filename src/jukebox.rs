//! Plays the user's own files. It has its own queue and knows nothing about
//! Spotify; main.rs makes sure that only one of the two is ever heard.

use crate::api::Track;
use crate::files::{self, careful};
use crate::outputs::Choice;
use crate::soloist::{now_ms, Command, Repeat, State, Upcoming, QUEUE_LIMIT};
use rodio::source::SeekError;
use rodio::{
    ChannelCount, CpalError, CpalErrorKind, Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Sample, SampleRate,
    Source,
};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

/// How often the end of a song is looked for.
const TICK: Duration = Duration::from_millis(100);
/// Later than this, Previous goes back to the start of the song.
const RESTART: Duration = Duration::from_secs(3);

pub enum Order {
    /// Without a first song a shuffled queue starts anywhere.
    Start {
        tracks: Vec<Track>,
        first: Option<usize>,
        shuffle: bool,
        volume: u8,
    },
    Do(Command),
    /// Plays this file after the current one.
    Enqueue(Track),
    /// Goes on with one of the next songs, counted from 0.
    Jump(usize),
    /// The user chose another sound output.
    Reopen,
    /// Forgets the queue.
    Stop,
}

#[derive(Default)]
struct Queue {
    tracks: Vec<Track>,
    /// Indices of `tracks` in the order they are played.
    order: Vec<usize>,
    at: usize,
    /// How many of the songs after the current one the user put there.
    queued: usize,
    /// How many `tracks` there were at the start. Those the user put into the
    /// queue come after them and are only played once.
    own: usize,
    shuffle: bool,
    repeat: Repeat,
}

impl Queue {
    fn start(&mut self, tracks: Vec<Track>, first: Option<usize>, shuffle: bool) {
        self.order = (0..tracks.len()).collect();
        self.at = first.unwrap_or(0).min(tracks.len().saturating_sub(1));
        self.own = tracks.len();
        self.queued = 0;
        self.tracks = tracks;
        self.shuffle = shuffle;
        if shuffle && first.is_none() {
            crate::mix(&mut self.order);
        } else if shuffle {
            self.set_shuffle(true);
        }
    }

    fn current(&self) -> Option<&Track> {
        self.tracks.get(*self.order.get(self.at)?)
    }

    /// The current song stays the current one.
    fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        let Some(&current) = self.order.get(self.at) else { return };
        // What the user put into the queue stays next.
        let queued: Vec<_> = self.order[self.at + 1..].iter().copied().filter(|i| *i >= self.own).collect();
        self.queued = queued.len();
        // A song from the queue has no place of its own, but the one before has.
        let before = self.order[..self.at].iter().rfind(|i| **i < self.own);
        let place = if current < self.own { current } else { before.map_or(0, |i| i + 1) };
        self.order = (0..self.own).filter(|i| *i != current).collect();
        self.at = if on { 0 } else { place };
        self.order.insert(self.at, current);
        if on {
            crate::mix(&mut self.order[1..]);
        }
        self.order.splice(self.at + 1..self.at + 1, queued);
    }

    fn enqueue(&mut self, track: Track) {
        self.queued += 1;
        self.order.insert(self.at + self.queued, self.tracks.len());
        self.tracks.push(track);
    }

    /// The songs after the current one.
    fn upcoming(&self) -> Vec<Upcoming> {
        let next = self.order.iter().skip(self.at + 1).take(QUEUE_LIMIT).enumerate();
        next.map(|(position, i)| Upcoming {
            track: Track { position, ..self.tracks[*i].clone() },
            queued: position < self.queued,
        })
        .collect()
    }

    fn jump(&mut self, to: usize) {
        self.at = (self.at + 1 + to).min(self.order.len().saturating_sub(1));
        self.queued = self.queued.saturating_sub(to + 1);
    }

    /// Returns false at the end, and goes back to the start.
    fn next(&mut self) -> bool {
        self.at += 1;
        self.queued = self.queued.saturating_sub(1);
        if self.at < self.order.len() {
            return true;
        }
        self.order.retain(|i| *i < self.own);
        self.at = 0;
        self.repeat != Repeat::Off
    }

    fn previous(&mut self) {
        // The song that is left comes before them now.
        self.queued = 0;
        self.at = match self.at {
            0 if self.repeat != Repeat::Off => self.order.len().saturating_sub(1),
            at => at.saturating_sub(1),
        };
    }
}

enum Trouble {
    File,
    Sound,
}

/// An open sound device. Kept only while music plays: an open one costs power.
struct Output {
    player: Player,
    /// Where in the song `player` started.
    from: Duration,
    device: MixerDeviceSink,
    /// The device is gone, for example because headphones were unplugged.
    lost: Arc<AtomicBool>,
}

struct Jukebox<S, U, P> {
    choice: Arc<Choice>,
    queue: Queue,
    output: Option<Output>,
    /// Where to go on after a pause.
    paused_at: Duration,
    /// Length of the current song when its tags do not tell.
    measured: u64,
    volume: u8,
    on_state: S,
    on_upcoming: U,
    on_problem: P,
}

/// Runs until the sender is gone.
pub fn run(
    orders: Receiver<Order>,
    choice: Arc<Choice>,
    on_state: impl Fn(State),
    on_upcoming: impl Fn(Vec<Upcoming>),
    on_problem: impl Fn(String),
) {
    let mut jukebox = Jukebox {
        choice,
        queue: Queue::default(),
        output: None,
        paused_at: Duration::ZERO,
        measured: 0,
        volume: 50,
        on_state,
        on_upcoming,
        on_problem,
    };
    loop {
        // A quiet jukebox sleeps until it is needed.
        let order = match jukebox.output {
            Some(_) => orders.recv_timeout(TICK),
            None => orders.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match order {
            Ok(order) => jukebox.obey(order),
            Err(RecvTimeoutError::Timeout) => jukebox.look(),
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

impl<S: Fn(State), U: Fn(Vec<Upcoming>), P: Fn(String)> Jukebox<S, U, P> {
    fn obey(&mut self, order: Order) {
        match order {
            Order::Start { tracks, first, shuffle, volume } => {
                self.volume = volume;
                self.queue.start(tracks, first, shuffle);
                self.play(Duration::ZERO);
            }
            Order::Stop => {
                self.output = None;
                self.queue = Queue::default();
                self.paused_at = Duration::ZERO;
            }
            Order::Do(command) => self.command(command),
            Order::Enqueue(track) if !self.queue.tracks.is_empty() => self.queue.enqueue(track),
            Order::Enqueue(_) => {}
            Order::Jump(to) => {
                self.queue.jump(to);
                self.play(Duration::ZERO);
            }
            Order::Reopen if self.output.is_some() => {
                self.pause();
                self.play(self.paused_at);
            }
            Order::Reopen => {}
        }
        self.report();
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Activate | Command::Enqueue(_) | Command::ListQueue => {}
            Command::Play if self.output.is_some() => {}
            Command::Play => self.play(self.paused_at),
            Command::Pause => self.pause(),
            Command::Next => {
                let more = self.queue.next();
                self.go(more);
            }
            Command::Previous => {
                if self.position() < RESTART {
                    self.queue.previous();
                }
                self.go(true);
            }
            Command::Seek(ms) => {
                let to = Duration::from_millis(ms);
                if self.output.is_none() {
                    self.paused_at = to;
                } else if let Err(trouble) = self.open(to) {
                    match trouble {
                        // What is open already plays on.
                        Trouble::File => (self.on_problem)("This file cannot be opened any more.".into()),
                        Trouble::Sound => self.no_sound(to),
                    }
                }
            }
            Command::Volume(volume) => {
                self.volume = volume;
                if let Some(output) = &self.output {
                    output.player.set_volume(loudness(volume));
                }
            }
            Command::Shuffle(on) => self.queue.set_shuffle(on),
            Command::Repeat(repeat) => self.queue.repeat = repeat,
        }
    }

    /// To the start of the current song, playing if music plays and `on`.
    fn go(&mut self, on: bool) {
        if on && self.output.is_some() {
            self.play(Duration::ZERO);
        } else {
            self.output = None;
            self.paused_at = Duration::ZERO;
            self.measured = 0;
        }
    }

    fn pause(&mut self) {
        self.paused_at = self.position();
        self.output = None;
    }

    fn position(&self) -> Duration {
        self.output.as_ref().map_or(self.paused_at, |o| o.from + o.player.get_pos())
    }

    /// Looks whether the song ended or the sound device vanished.
    fn look(&mut self) {
        let Some(output) = &self.output else { return };
        if output.lost.load(SeqCst) {
            // Not on through the speakers for everybody to hear.
            self.pause();
        } else if output.player.empty() {
            let more = self.queue.repeat == Repeat::Track || self.queue.next();
            self.go(more);
        } else {
            return;
        }
        self.report();
    }

    /// Plays the current song. Files that cannot be played are skipped.
    fn play(&mut self, from: Duration) {
        let mut from = from;
        for _ in 0..self.queue.tracks.len() {
            match self.open(from) {
                Ok(()) => return,
                Err(Trouble::Sound) => return self.no_sound(from),
                Err(Trouble::File) => {
                    let title = self.queue.current().map_or("", |t| &t.title);
                    (self.on_problem)(format!("Skipped \"{title}\": it cannot be played."));
                    from = Duration::ZERO;
                    if !self.queue.next() {
                        break;
                    }
                }
            }
        }
        self.output = None;
        self.paused_at = Duration::ZERO;
    }

    fn no_sound(&mut self, at: Duration) {
        self.output = None;
        self.paused_at = at;
        (self.on_problem)("Windows has no sound output to play on.".into());
    }

    fn open(&mut self, from: Duration) -> Result<(), Trouble> {
        let path = self.queue.current().and_then(|t| files::path_of(&t.uri)).ok_or(Trouble::File)?;
        let mut song = Song::open(path).ok_or(Trouble::File)?;
        self.measured = song.total_duration().map_or(0, |d| d.as_millis() as u64);
        // A file that cannot be searched starts over.
        let from = if from.is_zero() || song.try_seek(from).is_ok() { from } else { Duration::ZERO };

        let (device, lost) = match self.output.take() {
            Some(output) if !output.lost.load(SeqCst) => (output.device, output.lost),
            _ => open_device(&self.choice).ok_or(Trouble::Sound)?,
        };
        let player = Player::connect_new(device.mixer());
        player.set_volume(loudness(self.volume));
        player.append(song);
        self.output = Some(Output { player, from, device, lost });
        Ok(())
    }

    fn report(&self) {
        let mut state =
            State { connected: true, logged_in: true, active: true, volume: self.volume, ..State::default() };
        state.shuffle = self.queue.shuffle;
        state.repeat = self.queue.repeat;
        if let Some(track) = self.queue.current() {
            state.uri = track.uri.clone();
            state.title = track.title.clone();
            state.artist = track.artist.clone();
            state.cover_url = track.cover_url.clone();
            state.large_cover_url = track.cover_url.clone();
            state.duration_ms = if track.duration_ms > 0 { track.duration_ms } else { self.measured };
            state.playing = self.output.is_some();
            state.speed = if state.playing { 1.0 } else { 0.0 };
            state.position_ms = self.position().as_millis() as u64;
            state.position_at_ms = now_ms();
        }
        (self.on_state)(state);
        (self.on_upcoming)(self.queue.upcoming());
    }
}

/// A decoded file that simply ends where it is too damaged to go on.
struct Song<D = Decoder<BufReader<File>>>(D);

impl Song {
    fn open(path: &Path) -> Option<Self> {
        careful(|| Decoder::try_from(File::open(path).ok()?).ok()).map(Song)
    }
}

impl<D: Source> Iterator for Song<D> {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        careful(|| self.0.next())
    }
}

impl<D: Source> Source for Song<D> {
    fn current_span_len(&self) -> Option<usize> {
        self.0.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.0.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.0.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.0.total_duration()
    }

    fn try_seek(&mut self, to: Duration) -> Result<(), SeekError> {
        let failed = SeekError::NotSupported { underlying_source: "damaged file" };
        careful(|| Some(self.0.try_seek(to))).unwrap_or(Err(failed))
    }
}

/// Opens the output the user chose. The flag tells when it is gone.
pub fn open_device(choice: &Choice) -> Option<(MixerDeviceSink, Arc<AtomicBool>)> {
    let lost = Arc::new(AtomicBool::new(false));
    let flag = lost.clone();
    let builder = match choice.device() {
        Some((_, device)) => DeviceSinkBuilder::from_device(device),
        None => DeviceSinkBuilder::from_default_device(),
    }
    .ok()?;
    let on_error = move |error: CpalError| {
        // These are only worth a crackle, the sound goes on.
        if !matches!(error.kind(), CpalErrorKind::Xrun | CpalErrorKind::RealtimeDenied | CpalErrorKind::DeviceChanged) {
            flag.store(true, SeqCst);
        }
    };
    let mut device = builder.with_error_callback(on_error).open_stream().ok()?;
    device.log_on_drop(false);
    Some((device, lost))
}

/// Ears do not hear loudness evenly: half way should sound like half.
fn loudness(volume: u8) -> f32 {
    (f32::from(volume) / 100.0).powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracks(count: usize) -> Vec<Track> {
        let track = |i: usize| Track {
            title: i.to_string(),
            artist: String::new(),
            uri: format!("file:{i}"),
            duration_ms: 0,
            position: i,
            cover_url: String::new(),
            ..Track::default()
        };
        (0..count).map(track).collect()
    }

    fn at(queue: &Queue) -> usize {
        queue.current().unwrap().position
    }

    #[test]
    fn plays_to_the_end_once_or_again() {
        let mut queue = Queue::default();
        assert!(queue.current().is_none() && !queue.next());
        queue.previous();
        queue.set_shuffle(true);
        queue.start(tracks(3), Some(1), false);
        assert_eq!(at(&queue), 1);
        assert!(queue.next());
        assert!(!queue.next(), "the end");
        assert_eq!(at(&queue), 0);
        queue.previous();
        assert_eq!(at(&queue), 0);
        queue.repeat = Repeat::Context;
        queue.previous();
        assert_eq!(at(&queue), 2);
        assert!(queue.next());
        assert_eq!(at(&queue), 0);
    }

    #[test]
    fn shuffling_plays_every_song_once_and_keeps_the_current_one() {
        let mut queue = Queue::default();
        queue.start(tracks(100), Some(40), true);
        assert_eq!(at(&queue), 40);
        let mut heard = vec![at(&queue)];
        while queue.next() {
            heard.push(at(&queue));
        }
        assert!(!heard[1..].is_sorted());
        heard.sort();
        assert!(heard.into_iter().eq(0..100));
        queue.next();
        let current = at(&queue);
        queue.set_shuffle(false);
        assert_eq!(at(&queue), current);
        assert!(current == 99 || (queue.next() && at(&queue) == current + 1));
        queue.start(tracks(100), None, true);
        assert!(!queue.order.is_sorted());
    }

    #[test]
    fn songs_put_into_the_queue_come_next_and_only_once() {
        let extra = |name: &str| Track { title: name.into(), uri: name.into(), ..Track::default() };
        let titles =
            |queue: &Queue| queue.upcoming().iter().map(|u| u.track.title.clone()).collect::<Vec<_>>().join(" ");
        let mut queue = Queue { repeat: Repeat::Context, ..Queue::default() };
        queue.start(tracks(5), Some(1), false);
        queue.enqueue(extra("x"));
        queue.enqueue(extra("y"));
        assert_eq!(titles(&queue), "x y 2 3 4");
        assert!(queue.upcoming().iter().map(|u| u.queued).eq([true, true, false, false, false]));
        // Shuffling leaves them where they are.
        queue.set_shuffle(true);
        assert!(titles(&queue).starts_with("x y ") && queue.upcoming().len() == 6);
        assert!(queue.next());
        queue.set_shuffle(false);
        assert_eq!((queue.current().unwrap().title.as_str(), titles(&queue).as_str()), ("x", "y 2 3 4"));
        queue.start(tracks(5), Some(1), false);
        queue.enqueue(extra("x"));
        queue.next();
        queue.set_shuffle(false);
        assert_eq!(titles(&queue), "2 3 4");
        queue.jump(1);
        assert_eq!((at(&queue), queue.queued), (3, 0));
        queue.jump(50);
        assert_eq!(at(&queue), 4);
        assert!(queue.next() && titles(&queue) == "1 2 3 4", "from the start, without the added song");
        queue.enqueue(extra("z"));
        queue.previous();
        queue.enqueue(extra("w"));
        assert!(titles(&queue).starts_with("w"));
        // Nor does going back lose them.
        queue.start(tracks(5), Some(1), false);
        queue.enqueue(extra("x"));
        queue.enqueue(extra("y"));
        queue.previous();
        assert_eq!(titles(&queue), "1 x y 2 3 4");
        queue.set_shuffle(true);
        assert!(titles(&queue).starts_with("x y ") && queue.upcoming().len() == 6);
    }

    #[test]
    fn a_decoder_that_panics_ends_the_song() {
        let mut left = 3;
        let broken = rodio::source::from_factory(move || {
            left -= 1;
            assert!(left > 0, "expected in this test");
            Some(rodio::source::Zero::new_samples(1u16.try_into().unwrap(), 8000u32.try_into().unwrap(), 5))
        });
        assert_eq!(Song(broken).count(), 10);
    }

    #[test]
    fn unplayable_files_end_quietly() {
        let (send, orders) = std::sync::mpsc::channel();
        send.send(Order::Start { tracks: tracks(3), first: Some(0), shuffle: false, volume: 0 }).unwrap();
        send.send(Order::Do(Command::Next)).unwrap();
        send.send(Order::Stop).unwrap();
        send.send(Order::Do(Command::Play)).unwrap();
        drop(send);
        let (states, problems) = (std::cell::RefCell::new(Vec::<State>::new()), std::cell::Cell::new(0));
        let choice = Arc::new(Choice::load("none".into()));
        run(orders, choice, |s| states.borrow_mut().push(s), |_| {}, |_| problems.set(problems.get() + 1));
        let states = states.into_inner();
        assert_eq!(states.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["0", "1", "", ""]);
        assert!(states.iter().all(|s| !s.playing));
        assert_eq!(problems.get(), 3);
    }
}
