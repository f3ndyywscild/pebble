#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod auth;
mod chime;
mod covers;
mod engine;
mod files;
mod glass;
mod hopes;
mod instance;
mod jar;
mod jukebox;
mod light;
mod lyrics;
mod media;
mod outputs;
mod pond;
mod remote;
mod sign;
mod soloist;
mod store;

use api::{Api, ApiError, Artist, Header, Item, Playlist, Start, Track};
use chime::Sound;
use covers::{Cache, Cover, Loader};
use engine::{Engine, Notice, DEVICE_NAME};
use hopes::{Hope, Hopes};
use image::DynamicImage;
use jar::Jar;
use jukebox::Order;
use lyrics::{Found, Lyrics, Problem};
use media::Key;
use outputs::Choice;
use remote::Device;
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{
    CloseRequestResponse, Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString,
    VecModel, Weak,
};
use soloist::{now_ms, Command, Repeat, State, Upcoming};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use winit::event::{ElementState, WindowEvent};
use winit::platform::windows::{CornerPreference, WindowExtWindows};

slint::include_modules!();

/// Covers are drawn at 68 px; this leaves room for high-DPI screens.
const COVER_SIZE: u32 = 136;
/// Drawn sizes of the covers in and above lists, before screen scaling.
const ROW_COVER: f32 = 44.0;
const LIST_COVER: f32 = 104.0;
/// Rows above and below the visible ones that get their covers early.
const SPARE_ROWS: usize = 6;
/// A little longer than the blend of two backdrops in main.slint.
const BLEND_TIME: Duration = Duration::from_millis(600);
/// How soft the edge is behind which a new theme spreads, before screen scaling.
const REVEAL_EDGE: f32 = 180.0;
/// How many songs are handed over when there is no playlist to play from.
const MAX_LOOSE_SONGS: usize = 100;
/// How many lists the way back remembers.
const MAX_HISTORY: usize = 50;
/// How long the window says that a song was added.
const DONE_TIME: Duration = Duration::from_secs(4);
const ACTIVATE_LIMIT: Duration = Duration::from_secs(4);
/// How long the menu waits for Spotify's list of devices.
const DEVICES_LIMIT: Duration = Duration::from_millis(1500);
/// How long Soloist gets to come back with another sound output.
const RESTART_LIMIT: Duration = Duration::from_secs(20);
/// How long one player gets to fall silent before the other one starts.
const SILENCE_LIMIT: Duration = Duration::from_secs(4);
/// A song has to stay for so long before Pebble asks whether the user likes it.
const HEART_DELAY: Duration = Duration::from_millis(900);
/// Soloist's own news about the queue are cut off here.
const QUEUE_NEWS: usize = 10;
/// Clicking wildly does not cover the window in ripples.
const MOST_TOUCHES: usize = 14;
/// Every step is a request then.
const MAX_REMOTE_JUMP: usize = 8;
/// The times of the sleep timer in minutes.
const SLEEP_TIMES: [u64; 4] = [15, 30, 45, 60];
const SLEEP_LOOK: Duration = Duration::from_millis(200);
const FADE_STEPS: u32 = 16;
const FADE_STEP: Duration = Duration::from_millis(350);
/// A song from Spotify that is heard within this time was started by Pebble, in
/// milliseconds.
const LATE_START: u64 = 8000;
/// A song has to stay for so long before its lyrics are looked for.
const LYRICS_DELAY: Duration = Duration::from_millis(250);
/// Lines start to light up a little early, so that they are bright when they are
/// sung. It also makes up for players that jump to a line not quite exactly.
const LYRICS_LEAD: u64 = 250;
/// The light starts with the voice, but takes a moment to be seen.
const LIGHT_LEAD: u64 = 90;

fn main() -> Result<(), slint::PlatformError> {
    // Not in AppData: programs started by packaged apps see a private copy of it.
    let root = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join(".pebble");
    let Some(instance) = instance::claim(&root) else { return Ok(()) };

    let window = MainWindow::new()?;
    let tray = Tray::new()?;
    window.set_playlists(Rc::new(VecModel::<PlaylistEntry>::default()).into());
    window.set_songs(Rc::new(VecModel::<Song>::default()).into());
    show(&window, &State::default());
    let theme_file = root.join("theme.txt");
    window.global::<Theme>().set_light(std::fs::read_to_string(&theme_file).is_ok_and(|t| t.trim() == "light"));
    window.on_toggle_theme({
        let weak = window.as_weak();
        move |from| {
            let window = weak.unwrap();
            let before = window.window().take_snapshot();
            let light = !window.global::<Theme>().get_light();
            window.global::<Theme>().set_light(light);
            paint_backdrop(&window, false);
            show_accents(&window, false);
            dress_window(&window);
            if let Ok(before) = before {
                let from = from.to_physical(window.window().scale_factor());
                OLD_THEME.set(Some((before, [from.x as f32, from.y as f32])));
                window.invoke_start_reveal();
                // Windows can be told to show no animations.
                if window.get_reveal() >= 1.0 {
                    OLD_THEME.set(None);
                }
            }
            let _ = std::fs::write(&theme_file, if light { "light" } else { "dark" });
        }
    });

    let jar = Jar::load(root.join("jar.txt"));
    window.set_jar_empty(jar.is_empty());
    JAR.set(Some(jar));
    window.set_touches(POND.with(|(model, _)| model.clone()).into());
    let pointer = Cell::new([0.0; 2]);
    window.window().on_winit_window_event(move |window, event| {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let at = position.to_logical::<f32>(window.scale_factor() as f64);
                pointer.set([at.x, at.y]);
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, .. } => {
                touch_the_pond(vec![pond::Touch {
                    at: pointer.get(),
                    width: 170.0,
                    strength: 0.6,
                    ..Default::default()
                }]);
            }
            _ => {}
        }
        EventResult::Propagate
    });

    window.on_old_theme({
        let weak = window.as_weak();
        move |progress| {
            let soft = REVEAL_EDGE * weak.unwrap().window().scale_factor();
            OLD_THEME.with_borrow(|old| {
                let Some((picture, from)) = old else { return Image::default() };
                Image::from_rgba8_premultiplied(glass::hole(picture, *from, progress, soft))
            })
        }
    });
    window.on_revealed(|| OLD_THEME.set(None));
    show_accents(&window, false);

    let now_lyrics_file = root.join("now_lyrics.txt");
    window.set_now_lyrics(std::fs::read_to_string(&now_lyrics_file).is_ok_and(|t| t.trim() == "on"));
    window.on_remember_now_lyrics({
        let weak = window.as_weak();
        move || {
            let on = weak.unwrap().get_now_lyrics();
            let _ = std::fs::write(&now_lyrics_file, if on { "on" } else { "off" });
        }
    });

    let (commands, queue) = channel();
    let (orders, order_queue) = channel();
    let (remote, remote_queue) = channel();
    let (current_covers, cover_queue) = channel();
    let (large_covers, large_cover_queue) = channel();
    let (lyrics_wanted, lyrics_queue) = channel();
    let output = Arc::new(Choice::load(root.join("sound_output.txt")));
    let (chimes, chime_queue) = channel();
    let sounds_file = root.join("button_sounds.txt");
    let sounds = Arc::new(AtomicBool::new(!std::fs::read_to_string(&sounds_file).is_ok_and(|t| t.trim() == "off")));
    tray.set_sounds(sounds.load(SeqCst));
    tray.on_cycle_sleep({
        let window = window.as_weak();
        move || window.unwrap().invoke_cycle_sleep()
    });
    tray.on_sounds_changed({
        let (tray, sounds) = (tray.as_weak(), sounds.clone());
        move || {
            let on = tray.unwrap().get_sounds();
            sounds.store(on, SeqCst);
            let _ = std::fs::write(&sounds_file, if on { "on" } else { "off" });
        }
    });
    let app = App {
        window: window.as_weak(),
        tray: tray.as_weak(),
        covers: Loader::new({
            let window = window.as_weak();
            move |cover, pixels| {
                let _ = window.upgrade_in_event_loop(move |w| {
                    GALLERY.with_borrow_mut(|g| g.cache.insert(cover, pixels.map(Image::from_rgb8)));
                    w.invoke_view_changed();
                });
            }
        }),
        history: Arc::default(),
        api: Arc::new(Api::new(root.clone())),
        engine: Arc::new(Engine::new(&root, output.clone())),
        state: Arc::default(),
        commands,
        queue: Arc::new(Mutex::new(Some(queue))),
        latest_sign_in: Arc::default(),
        latest_list: Arc::default(),
        latest_play: Arc::default(),
        folder_file: Arc::new(root.join("files_folder.txt")),
        files: Arc::default(),
        choosing: Arc::default(),
        orders,
        file_state: Arc::default(),
        remote,
        remote_state: Arc::default(),
        controls: Arc::default(),
        hopes: Arc::default(),
        current_covers,
        shown_cover: Arc::default(),
        large_covers,
        shown_large_cover: Arc::default(),
        lyrics_wanted,
        lyrics_of: Arc::default(),
        lyrics: Arc::new(lyrics::Finder::new()),
        output,
        output_change: Arc::default(),
        chimes,
        sounds,
        spotify_start: Arc::default(),
        upcoming: Arc::default(),
        file_upcoming: Arc::default(),
        queue_asked: Arc::default(),
        heart: Arc::default(),
        sleep: Arc::default(),
        volume_changes: Arc::default(),
    };
    {
        let choice = app.output.clone();
        app.background(move |_| chime::run(chime_queue, choice));
    }
    app.background(move |app| load_current_cover(cover_queue, &app));
    app.background(move |app| load_large_cover(large_cover_queue, &app));
    app.background(move |app| load_lyrics(lyrics_queue, &app));
    app.start_jukebox(order_queue);
    app.start_remote(remote_queue);
    app.connect_setup(&window);
    app.connect_library(&window);
    app.connect_player(&window);
    app.connect_tray(&window, &tray);
    let shown_again = app.clone();
    instance.on_second_start(move || shown_again.ui(reveal));

    window.set_client_id(app.api.client_id().into());
    window.set_page(app.current_page());
    if app.engine.is_ready() {
        app.start_player();
    }
    if app.api.has_sign_in() {
        app.load_playlists();
        app.open_list(Source::Liked);
    }
    window.show()?;
    paint_backdrop(&window, false);
    dress_window(&window);
    if tray.show().is_err() {
        // Nothing would be left on screen, so closing the window ends Pebble.
        window.window().on_close_requested(|| {
            let _ = slint::quit_event_loop();
            CloseRequestResponse::HideWindow
        });
    }
    slint::run_event_loop()
}

/// When the music shall stop by itself.
#[derive(Clone, Debug, Default, PartialEq)]
enum Sleep {
    #[default]
    Never,
    /// In Unix ms.
    At(u64),
    /// With the end of this song.
    After(String),
}

/// What a list shows.
#[derive(Clone, PartialEq)]
enum Source {
    Liked,
    Files,
    Albums,
    /// What plays next.
    Queue,
    /// A pebble for every song that was heard.
    Jar,
    Playlist {
        id: String,
        title: String,
        cover_url: String,
    },
    Album {
        id: String,
        title: String,
    },
    Artist {
        id: String,
        title: String,
    },
    /// The second value asks for more than the first results.
    Search(String, bool),
}

/// Whom the buttons and the bar at the bottom belong to.
#[derive(Clone, Default, PartialEq)]
enum Controls {
    /// Spotify on this computer.
    #[default]
    Here,
    Files,
    /// Spotify on another device.
    Remote(Device),
}

/// The address of a song, its title and artist, which can arrive after the address.
type SongKey = (String, String, String);

fn key_of(state: &State) -> SongKey {
    (state.uri.clone(), state.title.clone(), state.artist.clone())
}

#[derive(Clone)]
struct App {
    window: Weak<MainWindow>,
    tray: Weak<Tray>,
    covers: Loader,
    /// The lists opened so far. The last one is on screen.
    history: Arc<Mutex<Vec<Source>>>,
    api: Arc<Api>,
    engine: Arc<Engine>,
    state: Arc<Mutex<State>>,
    commands: Sender<Command>,
    /// Taken by the player when it starts, which happens once.
    queue: Arc<Mutex<Option<Receiver<Command>>>>,
    // Counters that let newer requests replace older ones still under way.
    latest_sign_in: Arc<AtomicU64>,
    latest_list: Arc<AtomicU64>,
    latest_play: Arc<AtomicU64>,
    /// Remembers where the user's files are.
    folder_file: Arc<PathBuf>,
    files: Arc<Mutex<Vec<files::Entry>>>,
    /// The dialog for the folder is open.
    choosing: Arc<AtomicBool>,
    orders: Sender<Order>,
    file_state: Arc<Mutex<State>>,
    remote: Sender<remote::Order>,
    remote_state: Arc<Mutex<State>>,
    /// Held while a player is told something, so that two never play at once.
    controls: Arc<Mutex<Controls>>,
    /// What the window shows before the player confirms it.
    hopes: Arc<Mutex<Hopes<Controls>>>,
    current_covers: Sender<String>,
    shown_cover: Arc<Mutex<String>>,
    large_covers: Sender<String>,
    /// The address of the large cover, while it is on screen.
    shown_large_cover: Arc<Mutex<Option<String>>>,
    lyrics_wanted: Sender<State>,
    /// The song whose lyrics are open, or on their way.
    lyrics_of: Arc<Mutex<Option<SongKey>>>,
    lyrics: Arc<lyrics::Finder>,
    /// Where both players are heard.
    output: Arc<Choice>,
    /// Held while the players move to another output.
    output_change: Arc<Mutex<()>>,
    chimes: Sender<chime::Order>,
    /// The buttons make sounds.
    sounds: Arc<AtomicBool>,
    /// When a song was last sent to Spotify on this computer that has not been
    /// heard yet, in Unix ms.
    spotify_start: Arc<AtomicU64>,
    /// What plays next on this computer: from Spotify, and of the user's files.
    upcoming: Arc<Mutex<Vec<Upcoming>>>,
    file_upcoming: Arc<Mutex<Vec<Upcoming>>>,
    /// The next news about the queue are an answer.
    queue_asked: Arc<AtomicBool>,
    /// The song whose heart is shown, and whether the user likes it if known.
    heart: Arc<Mutex<(String, Option<bool>)>>,
    sleep: Arc<Mutex<Sleep>>,
    /// How often the user changed the volume.
    volume_changes: Arc<AtomicU64>,
}

impl App {
    fn ui(&self, action: impl FnOnce(MainWindow) + Send + 'static) {
        let _ = self.window.upgrade_in_event_loop(action);
    }

    /// Runs slow work away from the window so it never freezes.
    fn background(&self, work: impl FnOnce(App) + Send + 'static) {
        let app = self.clone();
        std::thread::spawn(move || work(app));
    }

    /// Makes the sound of a button. A hidden window makes none.
    fn chime(&self, sound: Sound) {
        let shown = self.window.upgrade().is_some_and(|w| w.get_shown());
        if shown && self.sounds.load(SeqCst) {
            let volume = f32::from(self.current().volume) / 100.0;
            let _ = self.chimes.send(chime::Order::Play(sound, volume));
        }
    }

    fn message(&self, text: String) {
        self.ui(move |w| w.set_message(text.into()));
    }

    fn report(&self, error: ApiError) {
        if matches!(error, ApiError::SignedOut | ApiError::NotPermitted) {
            let signed_in = matches!(error, ApiError::NotPermitted);
            let client_id = self.api.client_id();
            self.ui(move |w| {
                w.set_signed_in(signed_in);
                w.set_client_id(client_id.into());
                w.set_page(Page::SignIn);
                reveal(w);
            });
        }
        self.message(error.to_string());
    }

    fn current_page(&self) -> Page {
        if !self.api.has_sign_in() {
            Page::SignIn
        } else if !self.engine.is_ready() {
            Page::Key
        } else if !self.engine.is_paired() {
            Page::Pair
        } else {
            Page::Player
        }
    }

    fn connect_setup(&self, window: &MainWindow) {
        let app = self.clone();
        window.on_sign_in(move |id| app.sign_in(id.trim().to_owned()));

        let app = self.clone();
        window.on_install(move |key| app.install(key.trim().to_owned()));

        let app = self.clone();
        window.on_change_key(move || {
            app.ui(|w| {
                w.set_message(SharedString::new());
                w.set_page(Page::Key);
            })
        });

        let app = self.clone();
        window.on_sign_out(move || app.sign_out());

        let app = self.clone();
        window.on_stay_signed_in(move || {
            let window = app.window.unwrap();
            if window.get_page() == Page::SignIn {
                // Stops waiting for the browser.
                app.latest_sign_in.fetch_add(1, SeqCst);
                window.set_busy(false);
                window.set_message(SharedString::new());
            }
            window.set_page(app.current_page());
        });

        let app = self.clone();
        window.on_open_link(move |link| {
            let url = match link {
                Link::Dashboard => "https://developer.spotify.com/dashboard".to_owned(),
                Link::SoloistKey => "https://developer.spotify.com/dashboard/soloist".to_owned(),
                Link::CurrentSong => match song_link(&app.current().uri) {
                    Some(url) => url,
                    None => return,
                },
            };
            let _ = open::that_detached(url);
        });
    }

    fn sign_in(&self, client_id: String) {
        if !auth::valid_client_id(&client_id) {
            return self.message("That is not a Client ID. It has 32 letters and digits.".into());
        }
        let ticket = self.latest_sign_in.fetch_add(1, SeqCst) + 1;
        self.ui(|w| {
            w.set_busy(true);
            w.set_message("Finish signing in in your browser.".into());
        });
        self.background(move |app| {
            let latest = app.latest_sign_in.clone();
            let result = app.api.sign_in(&client_id, || latest.load(SeqCst) != ticket);
            if latest.load(SeqCst) != ticket {
                return;
            }
            let signed_in = result.is_ok();
            let page = app.current_page();
            app.ui(move |w| {
                w.set_busy(false);
                w.set_message(result.err().unwrap_or_default().into());
                if signed_in {
                    w.set_page(page);
                }
            });
            if signed_in {
                app.load_playlists();
                app.open_list(Source::Liked);
            }
        });
    }

    /// Deletes the sign-in, and Soloist with its key and its own sign-in.
    fn sign_out(&self) {
        // Nothing on its way may still arrive.
        for latest in [&self.latest_sign_in, &self.latest_list, &self.latest_play] {
            latest.fetch_add(1, SeqCst);
        }
        self.history.lock().unwrap().clear();
        self.lyrics.forget();
        {
            let mut controls = self.controls.lock().unwrap();
            *controls = Controls::Here;
            let _ = self.orders.send(Order::Stop);
            let _ = self.remote.send(remote::Order::Stop);
        }
        self.ui(|w| w.set_busy(true));
        self.background(|app| {
            // Both are tried, whatever becomes of the first.
            let result = app.api.sign_out().and(app.engine.forget());
            app.ui(move |w| {
                w.set_busy(false);
                w.set_loading(false);
                show_lists(&w);
                replace_songs(&w, Vec::new());
                replace_playlists(&w, Vec::new());
                w.set_signed_in(false);
                w.set_page(Page::SignIn);
                let jar = JAR.with_borrow_mut(|jar| jar.as_mut().map_or(Ok(()), Jar::forget));
                w.set_jar_empty(true);
                w.set_message(result.and(jar).err().unwrap_or_default().into());
            });
        });
    }

    fn install(&self, key: String) {
        if key.is_empty() || key.len() > 4096 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return self.message("Paste your Soloist key first.".into());
        }
        self.ui(|w| {
            w.set_busy(true);
            w.set_message(SharedString::new());
        });
        self.background(move |app| {
            let result = app.engine.set_up(&key);
            if result.is_ok() {
                app.start_player();
            }
            let page = app.current_page();
            app.ui(move |w| {
                w.set_busy(false);
                w.set_message(result.err().unwrap_or_default().into());
                w.set_page(page);
            });
        });
    }

    /// Starts Soloist and follows what it plays.
    fn start_player(&self) {
        let Some(queue) = self.queue.lock().unwrap().take() else { return };
        self.background(|app| {
            let problem = app.engine.run(|notice| match notice {
                Notice::Problem(text) => app.message(text),
                Notice::KeyRefused => app.ui(|w| {
                    w.set_page(Page::Key);
                    w.set_message(
                        "Spotify refused this Soloist key. Click \"Get a key\", make a new one and paste it here."
                            .into(),
                    );
                    reveal(w);
                }),
            });
            app.message(problem);
        });

        let app = self.clone();
        soloist::start(
            self.engine.data_dir(),
            queue,
            move |new| {
                let old = std::mem::replace(&mut *app.state.lock().unwrap(), new.clone());
                // Started from another device, or later than expected.
                if new.audible() && !old.audible() {
                    let late = now_ms() < app.spotify_start.swap(0, SeqCst) + LATE_START;
                    if late && app.controls() == Controls::Files {
                        // The user chose a file while Spotify was still starting a song.
                        let _ = app.commands.send(Command::Pause);
                    } else {
                        app.take_over();
                    }
                }
                if new.logged_in && !app.engine.is_paired() {
                    app.engine.mark_paired();
                    let page = app.current_page();
                    app.ui(move |w| w.set_page(page));
                }
                app.refresh();
            },
            {
                let app = self.clone();
                move |upcoming| {
                    // Of its own accord Soloist only tells the first songs.
                    let answer = app.queue_asked.swap(false, SeqCst);
                    if !answer && upcoming.len() == QUEUE_NEWS && app.queue_is_open() {
                        app.queue_asked.store(true, SeqCst);
                        let _ = app.commands.send(Command::ListQueue);
                    }
                    *app.upcoming.lock().unwrap() = upcoming;
                    app.show_queue(&Controls::Here);
                }
            },
        );
    }

    fn start_jukebox(&self, queue: Receiver<Order>) {
        self.background(move |app| {
            let on_state = |new| {
                *app.file_state.lock().unwrap() = new;
                app.refresh();
            };
            let on_upcoming = |new| {
                let old = std::mem::replace(&mut *app.file_upcoming.lock().unwrap(), new);
                if old != *app.file_upcoming.lock().unwrap() {
                    app.show_queue(&Controls::Files);
                }
            };
            jukebox::run(queue, app.output.clone(), on_state, on_upcoming, |problem| app.message(problem));
        });
    }

    /// The state of whichever player the controls belong to, as the user should
    /// see it. What a player really does is in its own state.
    fn current(&self) -> State {
        let controls = self.controls.lock().unwrap();
        let state = match *controls {
            Controls::Here => &self.state,
            Controls::Files => &self.file_state,
            Controls::Remote(_) => &self.remote_state,
        };
        let state = state.lock().unwrap().clone();
        self.hopes.lock().unwrap().show(state, controls.clone(), now_ms())
    }

    /// Shows what the user asked for before the player confirms it. Gives the
    /// number of the turn, see `Hopes::is_current`.
    fn hope(&self, hope: Hope) -> u64 {
        let shown = self.current();
        let turn = self.hopes.lock().unwrap().add(hope, &shown, now_ms());
        self.refresh();
        turn
    }

    fn give_up(&self) {
        self.hopes.lock().unwrap().clear();
        self.refresh();
    }

    /// Shows the current state in the window and the tray.
    fn refresh(&self) {
        let app = self.clone();
        self.ui(move |w| {
            let state = app.current();
            show(&w, &state);
            fill_jar(&w, &state);
            app.follow_song(&w, &state);
            {
                let hopes = app.hopes.lock().unwrap();
                w.set_waiting(hopes.is_waiting(now_ms()));
                w.set_starting(hopes.starting().into());
                if let Some(wait) = hopes.next_change(now_ms()) {
                    let app = app.clone();
                    let again = move || app.refresh();
                    NEXT_CHANGE.with(|t| t.start(slint::TimerMode::SingleShot, Duration::from_millis(wait), again));
                }
            }
            w.set_elsewhere(match app.controls() {
                Controls::Remote(device) => device.name.into(),
                _ => SharedString::new(),
            });
            if let Some(tray) = app.tray.upgrade() {
                show_in_tray(&tray, &state);
            }
            app.show_in_system(&state);
            let mut shown = app.shown_cover.lock().unwrap();
            if *shown != state.cover_url {
                shown.clone_from(&state.cover_url);
                let _ = app.current_covers.send(state.cover_url);
            }
        });
    }

    /// A media key was pressed.
    fn press(&self, key: Key) {
        self.ui(move |w| match key {
            Key::Play if !w.get_playing() => w.invoke_toggle_play(),
            Key::Pause if w.get_playing() => w.invoke_toggle_play(),
            Key::Play | Key::Pause => {}
            Key::Next => w.invoke_next(),
            Key::Previous => w.invoke_previous(),
        });
    }

    /// Shows the song in the media controls of Windows, once there is one.
    fn show_in_system(&self, state: &State) {
        SYSTEM.with_borrow_mut(|system| {
            if system.is_none() && !state.uri.is_empty() {
                let app = self.clone();
                let controls = media::Controls::new(move |key| app.press(key));
                // Without them Pebble works as well.
                *system = Some(controls.ok());
            }
            if let Some(Some(controls)) = system {
                let _ = controls.show(state);
            }
        });
    }

    /// Gets what the open views show of the current song.
    fn follow_song(&self, window: &MainWindow, state: &State) {
        self.follow_lyrics(window, state);
        self.follow_heart(window, state);
        let open = window.get_now_visible() && window.get_shown();
        let url = open.then(|| state.large_cover_url.clone());
        let mut shown = self.shown_large_cover.lock().unwrap();
        if *shown != url {
            shown.clone_from(&url);
            match url {
                Some(url) if !url.is_empty() => _ = self.large_covers.send(url),
                _ => show_large_cover(window, None),
            }
        }
    }

    /// Asks for the words of the current song while they are open, and drops
    /// them when they are not needed.
    fn follow_lyrics(&self, window: &MainWindow, state: &State) {
        let open = window.get_lyrics_shown() && window.get_shown();
        let song = open.then(|| key_of(state));
        let mut shown = self.lyrics_of.lock().unwrap();
        if *shown == song {
            return;
        }
        let known = !state.uri.is_empty();
        shown.clone_from(&song);
        drop(shown);
        let note = if known { "Looking for lyrics..." } else { "Start a song to see its lyrics." };
        show_lyrics(window, Lyrics::default(), note);
        if open && known {
            let _ = self.lyrics_wanted.send(state.clone());
        }
    }

    /// Does what the user asked for, and shows it at once.
    fn command(&self, command: Command) {
        self.hope(Hope::Do(command.clone()));
        if matches!(command, Command::Volume(_)) {
            self.volume_changes.fetch_add(1, SeqCst);
        }
        self.tell(command);
    }

    /// Tells the player the controls belong to.
    fn tell(&self, command: Command) {
        let controls = self.controls.lock().unwrap();
        self.tell_to(&controls, command);
    }

    fn tell_to(&self, player: &Controls, command: Command) {
        match player {
            Controls::Here => _ = self.commands.send(command),
            Controls::Files => _ = self.orders.send(Order::Do(command)),
            Controls::Remote(_) => _ = self.remote.send(remote::Order::Do(command)),
        }
    }

    fn start_remote(&self, queue: Receiver<remote::Order>) {
        self.background(move |app| {
            let on_state = |new| {
                *app.remote_state.lock().unwrap() = new;
                app.refresh();
            };
            let on_moved = |device: &Device| {
                let here = device.name == DEVICE_NAME;
                let mut controls = app.controls.lock().unwrap();
                if matches!(*controls, Controls::Remote(_)) {
                    *controls = if here { Controls::Here } else { Controls::Remote(device.clone()) };
                }
                drop(controls);
                app.refresh();
                !here
            };
            remote::run(queue, app.api.clone(), on_state, on_moved, |e| {
                if matches!(e, ApiError::SignedOut) {
                    app.take_over();
                }
                app.give_up();
                app.report(e);
            });
        });
    }

    fn controls(&self) -> Controls {
        self.controls.lock().unwrap().clone()
    }

    /// Gives the controls to Spotify on this computer and silences the files.
    fn take_over(&self) {
        let mut controls = self.controls.lock().unwrap();
        match std::mem::take(&mut *controls) {
            Controls::Here => {}
            Controls::Files => _ = self.orders.send(Order::Do(Command::Pause)),
            Controls::Remote(_) => _ = self.remote.send(remote::Order::Stop),
        }
        drop(controls);
        self.refresh();
    }

    /// Pauses Spotify on this computer. False if it goes on.
    fn silence_spotify(&self) -> bool {
        if self.state.lock().unwrap().audible() {
            let _ = self.commands.send(Command::Pause);
            return wait_until(SILENCE_LIMIT, || !self.state.lock().unwrap().audible());
        }
        true
    }

    /// Plays the user's files once Spotify is silent.
    fn play_files(&self, first: Option<&str>, shuffle: bool) {
        let tracks: Vec<Track> = self.files.lock().unwrap().iter().map(|e| e.track.clone()).collect();
        let first = first.and_then(|uri| tracks.iter().position(|t| t.uri == uri));
        if tracks.is_empty() {
            return;
        }
        let volume = (self.window.unwrap().get_volume() * 100.0).round() as u8;
        let ticket = self.latest_play.fetch_add(1, SeqCst) + 1;
        let turn = self.hope(Hope::Start(first.map(|i| tracks[i].uri.clone()).unwrap_or_default()));
        self.background(move |app| {
            if !app.silence_spotify() {
                app.give_up();
                return app.message("Spotify does not stop. Pause it first.".into());
            }
            if let Controls::Remote(device) = app.controls() {
                // Even if it seems paused: someone may just have started it.
                match app.api.control(&Command::Pause, &device.id) {
                    Ok(()) | Err(ApiError::Forbidden(_) | ApiError::NotFound) => {}
                    Err(e) => {
                        app.give_up();
                        return app.report(e);
                    }
                }
            }
            let mut controls = app.controls.lock().unwrap();
            if !app.is_wanted(ticket, turn) || app.state.lock().unwrap().audible() {
                return;
            }
            app.message(String::new());
            *controls = Controls::Files;
            let _ = app.remote.send(remote::Order::Stop);
            let _ = app.orders.send(Order::Start { tracks, first, shuffle, volume });
        });
    }

    fn connect_library(&self, window: &MainWindow) {
        let app = self.clone();
        window.on_open_liked(move || app.open_list(Source::Liked));

        let app = self.clone();
        window.on_open_files(move || app.open_list(Source::Files));

        let app = self.clone();
        window.on_open_albums(move || app.open_list(Source::Albums));

        let app = self.clone();
        window.on_open_jar(move || app.open_list(Source::Jar));

        let app = self.clone();
        window.on_toggle_queue(move || {
            let window = app.window.unwrap();
            app.chime(Sound::On);
            if window.get_list_kind() != ListKind::Queue || window.get_lyrics_open() || window.get_now_open() {
                app.open_list(Source::Queue);
            } else if window.get_can_go_back() {
                app.go_back();
            } else {
                app.open_list(Source::Liked);
            }
        });

        let app = self.clone();
        window.on_toggle_heart(move || {
            let (uri, liked) = app.heart.lock().unwrap().clone();
            if let Some(liked) = liked.filter(|_| !uri.is_empty()) {
                app.like(uri, !liked);
            }
        });

        let app = self.clone();
        window.on_cycle_sleep(move || app.cycle_sleep());

        let app = self.clone();
        window.on_toggle_album(move || {
            let window = app.window.unwrap();
            let (uri, save) = (String::from(window.get_list_uri()), !window.get_album_saved());
            window.set_album_saved(save);
            let done = if save { "Added to your albums" } else { "Removed from your albums" };
            app.change_list(if save { Sound::Added } else { Sound::Off }, done.into(), move |app| {
                let result = app.api.like(&uri, save);
                let failed = result.is_err();
                app.ui(move |w| {
                    if failed && w.get_list_uri() == uri {
                        w.set_album_saved(!save);
                    }
                });
                result
            });
        });

        let app = self.clone();
        window.on_choose_folder(move || app.choose_folder());

        let app = self.clone();
        window.on_open_playlist(move |index| {
            let Some(window) = app.window.upgrade() else { return };
            if let Some(entry) = window.get_playlists().row_data(index as usize) {
                app.open_list(Source::Playlist {
                    id: entry.id.into(),
                    title: entry.name.into(),
                    cover_url: entry.large_cover_url.into(),
                });
            }
        });

        let app = self.clone();
        window.on_search(move |text, thorough| {
            {
                // What was typed on the way is not worth going back to.
                let mut history = app.history.lock().unwrap();
                history.pop_if(|last| matches!(last, Source::Search(..)));
            }
            app.open_list(Source::Search(text.into(), thorough));
        });

        let app = self.clone();
        window.on_go_back(move || app.go_back());

        window.on_people_of(|packed| {
            let people = api::unpack(&packed).into_iter().map(|a| Person { id: a.id.into(), name: a.name.into() });
            Rc::new(VecModel::from_iter(people)).into()
        });

        let app = self.clone();
        window.on_open_album(move |index| {
            let Some(song) = app.window.unwrap().get_songs().row_data(index as usize) else { return };
            app.open_album(song.album_id.into(), song.album.into(), song.uri.into());
        });

        let app = self.clone();
        window.on_open_artist(move |index, person| {
            // An album's own artists have no row.
            let song = usize::try_from(index).ok().and_then(|i| app.window.unwrap().get_songs().row_data(i));
            app.open_artist(person, song.map(|s| s.uri.into()).unwrap_or_default());
        });

        let app = self.clone();
        window.on_open_playing_album(move || {
            let window = app.window.unwrap();
            app.open_album(String::new(), String::new(), window.get_track_uri().into());
        });

        let app = self.clone();
        window.on_open_playing_artist(move |person| {
            app.open_artist(person, app.window.unwrap().get_track_uri().into());
        });

        let app = self.clone();
        window.on_show_shelves(move |uri| app.show_shelves(uri.into()));

        let app = self.clone();
        window.on_choose_shelf(move |shelf| app.choose_shelf(shelf));

        let app = self.clone();
        window.on_leave_search(move || {
            if app.window.unwrap().get_list_kind() == ListKind::Search {
                app.go_back();
            }
        });

        let loader = self.covers.clone();
        let weak = self.window.clone();
        window.on_view_changed(move || show_covers(&weak.unwrap(), &loader));

        let weak = self.window.clone();
        window.on_repaint(move || paint_backdrop(&weak.unwrap(), false));
        let weak = self.window.clone();
        let app = self.clone();
        window.on_repaint_softly(move || {
            let window = weak.unwrap();
            paint_backdrop(&window, true);
            app.chime(if window.get_now_open() { Sound::Open } else { Sound::Close });
        });

        let app = self.clone();
        window.on_play_song(move |index| {
            let Some(window) = app.window.upgrade() else { return };
            let songs = window.get_songs();
            let Some(song) = songs.row_data(index as usize) else { return };
            match song.kind {
                RowKind::Song => {}
                RowKind::Album => return app.open_album(song.album_id.into(), song.title.into(), String::new()),
                RowKind::Artist => {
                    return app.open_artist(Person { id: song.uri, name: song.title }, String::new());
                }
                RowKind::Heading => return,
            }
            if window.get_list_kind() == ListKind::Queue {
                return app.jump(song.position as usize, song.uri.into());
            }
            app.chime(Sound::Play);
            if window.get_list_kind() == ListKind::Files {
                return app.play_files(Some(&song.uri), false);
            }
            let context = window.get_list_uri();
            app.play(
                // Spotify cannot start an artist at a certain song.
                if context.is_empty() || window.get_list_kind() == ListKind::Artist {
                    let after = songs.iter().skip(index as usize).filter(|s| s.kind == RowKind::Song);
                    let uris = after.take(MAX_LOOSE_SONGS).map(|s| s.uri.into());
                    Start::Tracks(uris.collect())
                } else {
                    Start::Context { uri: context.into(), position: Some(song.position as usize) }
                },
                song.uri.into(),
                false,
            );
        });

        let app = self.clone();
        window.on_play_all(move |shuffle| {
            let Some(window) = app.window.upgrade() else { return };
            app.chime(Sound::Play);
            if window.get_list_kind() == ListKind::Files {
                return app.play_files(None, shuffle);
            }
            let mut songs: Vec<Song> = window.get_songs().iter().filter(|s| s.kind == RowKind::Song).collect();
            if shuffle {
                mix(&mut songs);
            }
            let context = window.get_list_uri();
            if context.is_empty() {
                // Already mixed, so Spotify's own shuffle is not needed.
                let uris: Vec<String> = songs.iter().take(MAX_LOOSE_SONGS).map(|s| s.uri.to_string()).collect();
                let first = uris.first().cloned().unwrap_or_default();
                app.play(Start::Tracks(uris), first, false);
            } else {
                // Without a first song Spotify did not list them, but it still plays them.
                let artist = window.get_list_kind() == ListKind::Artist;
                let position = songs.first().filter(|_| !artist).map(|song| song.position as usize);
                let first = songs.first().filter(|_| !artist).map(|song| song.uri.to_string()).unwrap_or_default();
                app.play(Start::Context { uri: context.into(), position }, first, shuffle);
            }
        });
    }

    fn load_playlists(&self) {
        // Signing out, or in as somebody else, makes the answer useless.
        let latest = self.latest_sign_in.clone();
        let ticket = latest.load(SeqCst);
        self.background(move |app| {
            let show = |playlists: Vec<Playlist>| {
                let latest = latest.clone();
                app.ui(move |w| {
                    if latest.load(SeqCst) != ticket {
                        return;
                    }
                    let entries = playlists
                        .into_iter()
                        .map(|p| PlaylistEntry {
                            name: p.name.into(),
                            id: p.id.into(),
                            uri: p.uri.into(),
                            cover_url: p.cover_url.into(),
                            large_cover_url: p.large_cover_url.into(),
                            editable: p.editable,
                            ..Default::default()
                        })
                        .collect();
                    replace_playlists(&w, entries);
                    w.invoke_view_changed();
                });
            };
            if let Err(e) = app.api.playlists(show) {
                app.report(e);
            }
        });
    }

    fn open_list(&self, source: Source) {
        {
            let mut history = self.history.lock().unwrap();
            if history.last() != Some(&source) {
                history.push(source);
            }
            if history.len() > MAX_HISTORY {
                history.remove(0);
            }
        }
        self.ui(|w| show_lists(&w));
        self.show_list();
    }

    fn go_back(&self) {
        {
            let mut history = self.history.lock().unwrap();
            if history.len() < 2 {
                return;
            }
            history.pop();
        }
        self.ui(|w| show_lists(&w));
        self.show_list();
    }

    /// Loads the last list of the history.
    fn show_list(&self) {
        let (source, can_go_back) = {
            let history = self.history.lock().unwrap();
            let Some(source) = history.last().cloned() else { return };
            (source, history.len() > 1)
        };
        let typed = match &source {
            Source::Search(text, _) => text.clone(),
            _ => String::new(),
        };
        self.ui(move |w| {
            w.set_can_go_back(can_go_back);
            // The user may already have typed on.
            if typed.is_empty() || w.get_search_text().is_empty() {
                w.set_search_text(typed.into());
            }
        });
        let none = String::new;
        let ticket = match &source {
            Source::Files => return self.open_files(),
            Source::Queue => {
                self.begin_list(ListKind::Queue, "Queue".into(), none(), none());
                return self.load_queue();
            }
            Source::Jar => {
                let ticket = self.begin_list(ListKind::Jar, "Pebble jar".into(), none(), none());
                return self.end_list(ticket, Ok(()));
            }
            Source::Albums => self.begin_list(ListKind::Albums, "Albums".into(), none(), none()),
            Source::Liked => self.begin_list(ListKind::Liked, "Liked songs".into(), none(), none()),
            Source::Playlist { id, title, cover_url } => {
                let uri = format!("spotify:playlist:{id}");
                self.begin_list(ListKind::Playlist, title.clone(), uri, cover_url.clone())
            }
            Source::Album { id, title } => {
                self.begin_list(ListKind::Album, title.clone(), format!("spotify:album:{id}"), none())
            }
            Source::Artist { id, title } => {
                self.begin_list(ListKind::Artist, title.clone(), format!("spotify:artist:{id}"), none())
            }
            Source::Search(text, _) => {
                self.begin_list(ListKind::Search, format!("Results for \"{text}\""), none(), none())
            }
        };
        self.background(move |app| {
            let songs = |rows, anew| app.add_songs(ticket, rows, anew);
            let page = |header: Option<Header>, rows| {
                if let Some(header) = header {
                    app.set_header(ticket, header);
                }
                app.add_songs(ticket, rows, false)
            };
            let result = match &source {
                Source::Files | Source::Queue | Source::Jar => Ok(()),
                Source::Albums => app.api.albums(page),
                Source::Liked => app.api.tracks(None, songs),
                Source::Playlist { id, .. } => app.api.tracks(Some(id), songs),
                Source::Album { id, .. } => app.api.album(id, page),
                Source::Artist { id, .. } => app.api.artist(id, page),
                Source::Search(text, thorough) => app.api.search(text, *thorough, |rows| {
                    let full = rows.iter().filter(|r| matches!(r, Item::Song(_))).count() == api::SEARCH_PAGE;
                    let more = full && !thorough;
                    app.when_open(ticket, move |w| w.set_more_found(more));
                    app.add_songs(ticket, rows, false)
                }),
            };
            app.end_list(ticket, result);
            if let Source::Album { id, .. } = &source {
                // Without an answer there is no button for it.
                if let Ok(saved) = app.api.is_liked(&format!("spotify:album:{id}")) {
                    app.when_open(ticket, move |w| {
                        w.set_album_saved(saved);
                        w.set_album_known(true);
                    });
                }
            }
        });
    }

    /// Changes the window unless another list was opened in the meantime.
    fn when_open(&self, ticket: u64, action: impl FnOnce(MainWindow) + Send + 'static) {
        let latest = self.latest_list.clone();
        self.ui(move |w| {
            if latest.load(SeqCst) == ticket {
                action(w);
            }
        });
    }

    fn set_header(&self, ticket: u64, header: Header) {
        self.when_open(ticket, move |w| {
            w.set_list_title(header.title.into());
            w.set_list_cover_url(header.cover_url.into());
            w.set_list_people(api::pack(&header.artists).into());
            w.set_list_year(header.year.into());
        });
    }

    /// Without an id, the album is looked up by one of its songs.
    fn open_album(&self, id: String, title: String, song: String) {
        if !id.is_empty() {
            return self.open_list(Source::Album { id, title });
        }
        self.look_up(song, |track| {
            let found = !track.album_id.is_empty();
            found.then_some(Source::Album { id: track.album_id, title: track.album })
        });
    }

    fn open_artist(&self, person: Person, song: String) {
        if !person.id.is_empty() {
            return self.open_list(Source::Artist { id: person.id.into(), title: person.name.into() });
        }
        let name = String::from(person.name);
        self.look_up(song, move |track| {
            let known = |a: &&Artist| !a.id.is_empty();
            let named = track.artists.iter().filter(known).find(|a| a.name == name);
            let artist = named.or(track.artists.iter().find(known))?.clone();
            Some(Source::Artist { id: artist.id, title: artist.name })
        });
    }

    /// Opens a page that belongs to a song, which has to be asked for first.
    fn look_up(&self, song: String, page: impl FnOnce(Track) -> Option<Source> + Send + 'static) {
        let before = self.latest_list.load(SeqCst);
        self.background(move |app| {
            let found = app.api.track(&song).and_then(|track| page(track).ok_or(ApiError::NotFound));
            if app.latest_list.load(SeqCst) != before {
                return;
            }
            match found {
                Ok(source) => app.open_list(source),
                Err(e) => app.report(e),
            }
        });
    }

    /// Opens the menu with the lists a song can be added to.
    fn show_shelves(&self, uri: String) {
        let window = self.window.unwrap();
        let shelf = |kind, name: &str| Shelf { kind, name: name.into(), ..Shelf::default() };
        let is_file = files::path_of(&uri).is_some();
        let mut shelves = Vec::new();
        // Files and Spotify play apart from each other.
        if is_file == (self.controls() == Controls::Files) && !self.current().uri.is_empty() {
            shelves.push(shelf(ShelfKind::Queue, "Add to the queue"));
        }
        if !is_file {
            let playlists = window.get_playlists();
            let own = |p: &PlaylistEntry| p.editable;
            if playlists.iter().any(|p| own(&p) && p.uri == window.get_list_uri()) {
                match copies_of(&window, &uri) {
                    0 => {}
                    1 => shelves.push(shelf(ShelfKind::Remove, "Remove from this playlist")),
                    n => shelves.push(shelf(ShelfKind::Remove, &format!("Remove all {n} from this playlist"))),
                }
            }
            shelves.push(shelf(ShelfKind::Heading, "Add to"));
            shelves.push(shelf(ShelfKind::Liked, "Liked songs"));
            shelves.push(shelf(ShelfKind::Create, "New playlist"));
            let lists = playlists.iter().filter(own);
            shelves.extend(lists.map(|p| Shelf {
                kind: ShelfKind::Playlist,
                id: p.id,
                name: p.name,
                ..Shelf::default()
            }));
        }
        if shelves.is_empty() {
            return self.message("Play a file first, then others can follow it.".into());
        }
        window.set_shelves(Rc::new(VecModel::from(shelves)).into());
        window.set_shelf_song(uri.as_str().into());
        window.set_shelves_opened(window.get_shelves_opened() + 1);
        if is_file {
            return;
        }
        // The mark follows as soon as Spotify answers.
        self.background(move |app| {
            if app.api.is_liked(&uri).unwrap_or(false) {
                app.ui(move |w| {
                    let shelves = w.get_shelves();
                    let place = shelves.iter().position(|s| s.kind == ShelfKind::Liked);
                    if let Some(place) = place.filter(|_| w.get_shelf_song() == uri) {
                        let name = "Liked songs (click to remove)".into();
                        shelves.set_row_data(
                            place,
                            Shelf { kind: ShelfKind::Liked, name, chosen: true, ..Shelf::default() },
                        );
                    }
                });
            }
        });
    }

    fn choose_shelf(&self, shelf: Shelf) {
        let window = self.window.unwrap();
        let uri = String::from(window.get_shelf_song());
        match shelf.kind {
            ShelfKind::Heading => {}
            ShelfKind::Queue => self.enqueue(uri),
            ShelfKind::Liked => self.like(uri, !shelf.chosen),
            ShelfKind::Playlist => {
                let (id, name) = (String::from(shelf.id), shelf.name);
                self.change_list(Sound::Added, format!("Added to {name}"), move |app| {
                    app.api.add_to_playlist(&id, &uri)?;
                    app.show_list_again(|open| matches!(open, Source::Playlist { id: open, .. } if *open == id));
                    Ok(())
                });
            }
            ShelfKind::Create => {
                // Named after its first song, as Spotify does it.
                let title = window.get_songs().iter().find(|s| s.uri == uri).map(|s| s.title);
                let name = String::from(title.unwrap_or_else(|| window.get_track_title()));
                self.change_list(Sound::Added, format!("Made the playlist \"{name}\""), move |app| {
                    app.api.create_playlist(&name, &uri)?;
                    app.load_playlists();
                    Ok(())
                });
            }
            ShelfKind::Remove => {
                let Some(id) = window.get_list_uri().strip_prefix("spotify:playlist:").map(str::to_owned) else {
                    return;
                };
                self.change_list(Sound::Off, format!("Removed from {}", window.get_list_title()), move |app| {
                    app.api.remove_from_playlist(&id, &uri)?;
                    app.ui(move |w| {
                        if w.get_list_uri().ends_with(&id) {
                            remove_song(&w, &uri);
                        }
                    });
                    Ok(())
                });
            }
        }
    }

    /// Changes something of the user's at Spotify and says so.
    fn change_list(
        &self,
        sound: Sound,
        done: String,
        change: impl FnOnce(&App) -> Result<(), ApiError> + Send + 'static,
    ) {
        self.background(move |app| match change(&app) {
            Ok(()) => {
                app.done(done);
                let chimes = app.clone();
                app.ui(move |_| chimes.chime(sound));
            }
            Err(e) => app.report(e),
        });
    }

    fn show_list_again(&self, is_it: impl FnOnce(&Source) -> bool) {
        let open = self.history.lock().unwrap().last().cloned();
        if open.is_some_and(|open| is_it(&open)) {
            self.show_list();
        }
    }

    /// Likes a song or stops that. The heart changes at once.
    fn like(&self, uri: String, on: bool) {
        self.show_heart(&uri, Some(on));
        let done = if on { "Added to Liked songs" } else { "Removed from Liked songs" };
        self.change_list(if on { Sound::Added } else { Sound::Off }, done.into(), move |app| {
            if let Err(e) = app.api.like(&uri, on) {
                app.show_heart(&uri, Some(!on));
                return Err(e);
            }
            if on {
                app.show_list_again(|open| *open == Source::Liked);
            } else if app.history.lock().unwrap().last() == Some(&Source::Liked) {
                app.ui(move |w| remove_song(&w, &uri));
            }
            Ok(())
        });
    }

    /// Shows whether the user likes this song, if it is the current one.
    fn show_heart(&self, uri: &str, liked: Option<bool>) {
        let mut heart = self.heart.lock().unwrap();
        if heart.0 != uri {
            return;
        }
        heart.1 = liked;
        drop(heart);
        self.ui(move |w| {
            w.set_heart_known(liked.is_some());
            w.set_liked(liked == Some(true));
        });
    }

    /// Asks once for every song that stays whether the user likes it.
    fn follow_heart(&self, window: &MainWindow, state: &State) {
        let uri = if window.get_shown() && state.uri.starts_with("spotify:track:") { state.uri.as_str() } else { "" };
        let mut heart = self.heart.lock().unwrap();
        if heart.0 == uri {
            return;
        }
        *heart = (uri.to_owned(), None);
        drop(heart);
        window.set_heart_known(false);
        window.set_liked(false);
        if uri.is_empty() {
            return;
        }
        let uri = uri.to_owned();
        self.background(move |app| {
            std::thread::sleep(HEART_DELAY);
            let wanted = || *app.heart.lock().unwrap() == (uri.clone(), None);
            if wanted() {
                let liked = app.api.is_liked(&uri);
                if wanted() {
                    // Without an answer there is no heart.
                    app.show_heart(&uri, liked.ok());
                }
            }
        });
    }

    fn enqueue(&self, uri: String) {
        if files::path_of(&uri).is_some() {
            let file = self.files.lock().unwrap().iter().find(|e| e.track.uri == uri).map(|e| e.track.clone());
            let Some(track) = file else { return };
            let _ = self.orders.send(Order::Enqueue(track));
        } else {
            self.tell(Command::Enqueue(uri));
        }
        self.chime(Sound::Added);
        self.done("Added to the queue".into());
        if matches!(self.controls(), Controls::Remote(_)) {
            let app = self.clone();
            // Spotify needs a moment until it tells.
            slint::Timer::single_shot(Duration::from_secs(1), move || app.reload_queue());
        }
    }

    fn queue_is_open(&self) -> bool {
        self.history.lock().unwrap().last() == Some(&Source::Queue)
    }

    fn reload_queue(&self) {
        if self.queue_is_open() {
            self.load_queue();
        }
    }

    /// Gets what plays next from whoever plays.
    fn load_queue(&self) {
        let controls = self.controls();
        match &controls {
            Controls::Files => self.show_queue(&controls),
            Controls::Here => {
                self.show_queue(&controls);
                self.queue_asked.store(true, SeqCst);
                let _ = self.commands.send(Command::ListQueue);
            }
            Controls::Remote(_) => {
                let ticket = self.latest_list.load(SeqCst);
                self.background(move |app| match app.api.queue() {
                    Ok(upcoming) => app.when_open(ticket, move |w| show_upcoming(&w, upcoming)),
                    Err(e) => app.end_list(ticket, Err(e)),
                });
            }
        }
    }

    /// Shows what is known to play next on this computer, if that is open.
    fn show_queue(&self, player: &Controls) {
        if !self.queue_is_open() || self.controls() != *player {
            return;
        }
        let known = if *player == Controls::Files { &self.file_upcoming } else { &self.upcoming };
        let upcoming = known.lock().unwrap().clone();
        self.when_open(self.latest_list.load(SeqCst), move |w| show_upcoming(&w, upcoming));
    }

    /// Goes on with one of the next songs, counted from 0.
    fn jump(&self, to: usize, uri: String) {
        self.chime(Sound::Skip);
        skip_over_the_pond(&self.window.unwrap());
        let controls = self.controls();
        if controls == Controls::Files {
            self.hope(Hope::Start(uri));
            let _ = self.orders.send(Order::Jump(to));
            return;
        }
        // Spotify can only go on step by step.
        if matches!(controls, Controls::Remote(_)) && to >= MAX_REMOTE_JUMP {
            return self.message("Spotify cannot jump that far on another device.".into());
        }
        self.hope(Hope::Start(uri));
        for _ in 0..=to {
            self.tell(Command::Next);
        }
    }

    /// Off, some times, the end of this song, and off again.
    fn cycle_sleep(&self) {
        let now = now_ms();
        let left = |at: u64| at.saturating_sub(now).div_ceil(60_000);
        let set = self.sleep.lock().unwrap().clone();
        let next = match set {
            Sleep::Never => SLEEP_TIMES.first().copied(),
            Sleep::At(at) => SLEEP_TIMES.into_iter().find(|minutes| *minutes > left(at)),
            Sleep::After(_) => return self.set_sleep(Sleep::Never),
        };
        let song = self.current().uri;
        self.set_sleep(match next {
            Some(minutes) => Sleep::At(now + minutes * 60_000),
            None if song.is_empty() => Sleep::Never,
            None => Sleep::After(song),
        });
    }

    fn set_sleep(&self, mut sleep: Sleep) {
        self.chime(if sleep == Sleep::Never { Sound::Off } else { Sound::On });
        *self.sleep.lock().unwrap() = sleep.clone();
        self.show_sleep();
        if sleep == Sleep::Never {
            return;
        }
        let mut before = self.current();
        self.background(move |app| loop {
            std::thread::sleep(SLEEP_LOOK);
            if *app.sleep.lock().unwrap() != sleep {
                return;
            }
            let state = app.current();
            let now = now_ms();
            let is_time = match &sleep {
                Sleep::Never => return,
                Sleep::At(at) => now >= *at,
                Sleep::After(song) => {
                    let left = state.duration_ms.saturating_sub(state.position_now(now));
                    let ends = state.uri == *song && state.playing && left <= SLEEP_LOOK.as_millis() as u64 * 2;
                    ends || (before.uri == *song && jar::finished(&before, &state, now))
                }
            };
            // The user went on to another song: then it is about that one.
            if !is_time && matches!(&sleep, Sleep::After(song) if *song != state.uri) && !state.uri.is_empty() {
                let next = Sleep::After(state.uri.clone());
                let mut current = app.sleep.lock().unwrap();
                if *current != sleep {
                    return;
                }
                *current = next.clone();
                sleep = next;
            }
            before = state.clone();
            if is_time {
                *app.sleep.lock().unwrap() = Sleep::Never;
                app.show_sleep();
                let player = app.controls();
                let faded = matches!(sleep, Sleep::At(_)) && state.playing && !matches!(player, Controls::Remote(_));
                if !faded {
                    return app.command(Command::Pause);
                }
                let changes = app.volume_changes.load(SeqCst);
                let undisturbed = || app.volume_changes.load(SeqCst) == changes;
                if app.fade_out(&player, state.volume, || undisturbed() && app.controls() == player) {
                    app.command(Command::Pause);
                    wait_until(SILENCE_LIMIT, || !app.is_heard_here());
                }
                // Whoever changes the volume meanwhile is awake: then it stays so,
                // and the music goes on.
                if undisturbed() {
                    app.tell_to(&player, Command::Volume(state.volume));
                }
                return;
            }
            app.show_sleep();
        });
    }

    /// Something plays through this computer.
    fn is_heard_here(&self) -> bool {
        self.state.lock().unwrap().audible() || self.file_state.lock().unwrap().playing
    }

    /// Takes the volume down slowly, but not on other devices, which would take
    /// too many requests. False if it was not wanted any more.
    fn fade_out(&self, player: &Controls, volume: u8, wanted: impl Fn() -> bool) -> bool {
        for step in (1..FADE_STEPS).rev() {
            if !wanted() {
                return false;
            }
            self.tell_to(player, Command::Volume((volume as u32 * step / FADE_STEPS) as u8));
            std::thread::sleep(FADE_STEP);
        }
        wanted()
    }

    fn show_sleep(&self) {
        let text = match &*self.sleep.lock().unwrap() {
            Sleep::Never => String::new(),
            Sleep::At(at) => format!("Stops in {} min", at.saturating_sub(now_ms()).div_ceil(60_000).max(1)),
            Sleep::After(_) => "Stops after this song".into(),
        };
        let tray = self.tray.clone();
        self.ui(move |w| {
            if w.get_sleep() != text {
                w.set_sleep(text.as_str().into());
                if let Some(tray) = tray.upgrade() {
                    tray.set_sleep(text.into());
                }
            }
        });
    }

    fn done(&self, text: String) {
        self.ui(move |w| {
            w.set_message(SharedString::new());
            w.set_done(text.as_str().into());
            let weak = w.as_weak();
            slint::Timer::single_shot(DONE_TIME, move || {
                if let Some(w) = weak.upgrade().filter(|w| w.get_done() == text) {
                    w.set_done(SharedString::new());
                }
            });
        });
    }

    fn open_files(&self) {
        let folder = std::fs::read_to_string(&*self.folder_file).ok().map(PathBuf::from);
        let ticket = self.begin_list(ListKind::Files, "Files".into(), String::new(), String::new());
        let has_folder = folder.is_some();
        self.ui(move |w| w.set_has_folder(has_folder));
        self.background(move |app| {
            // Another list may already be open, but never another scan's songs.
            let mut known = Vec::new();
            {
                let mut files = app.files.lock().unwrap();
                if app.latest_list.load(SeqCst) == ticket {
                    known = std::mem::take(&mut *files);
                }
            }
            let result = folder.map_or(Ok(()), |folder| {
                files::scan(&folder, known, |found| {
                    let mut files = app.files.lock().unwrap();
                    if app.latest_list.load(SeqCst) != ticket {
                        return false;
                    }
                    files.extend_from_slice(&found);
                    app.add_songs(ticket, found.into_iter().map(|e| Item::Song(e.track)).collect(), false)
                })
            });
            app.end_list(ticket, result.map_err(ApiError::Other));
        });
    }

    fn choose_folder(&self) {
        if self.choosing.swap(true, SeqCst) {
            return;
        }
        self.background(|app| {
            let old = std::fs::read_to_string(&*app.folder_file).ok().map(PathBuf::from);
            let music = || std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join("Music"));
            let mut dialog = rfd::FileDialog::new().set_title("Choose a folder with music");
            if let Some(start) = old.filter(|f| f.is_dir()).or_else(music) {
                dialog = dialog.set_directory(start);
            }
            let chosen = dialog.pick_folder();
            app.choosing.store(false, SeqCst);
            let Some(folder) = chosen else { return };
            let saved = folder.to_str().ok_or("its name has unusual characters".to_owned());
            match saved.and_then(|f| std::fs::write(&*app.folder_file, f).map_err(|e| e.to_string())) {
                Ok(()) => app.open_list(Source::Files),
                Err(e) => app.message(format!("Could not remember this folder: {e}")),
            }
        });
    }

    fn begin_list(&self, kind: ListKind, title: String, uri: String, cover_url: String) -> u64 {
        let ticket = self.latest_list.fetch_add(1, SeqCst) + 1;
        self.ui(move |w| {
            // Search results stay until the new ones arrive, so typing does not flicker.
            if kind != ListKind::Search {
                replace_songs(&w, Vec::new());
            }
            GALLERY.with_borrow_mut(|g| {
                g.cache.forget_failures();
                g.outdated = true;
            });
            w.set_list_kind(kind);
            w.set_has_list_cover(false);
            w.set_list_title(title.into());
            w.set_list_uri(uri.into());
            w.set_list_cover_url(cover_url.into());
            w.set_list_people(SharedString::new());
            w.set_list_year(SharedString::new());
            w.set_more_found(false);
            w.set_unlisted(false);
            w.set_album_known(false);
            w.set_loading(true);
            if w.get_page() == Page::Player {
                w.set_message(SharedString::new());
            }
            w.invoke_view_changed();
        });
        ticket
    }

    /// Adds to the list, or starts it anew. Returns false when another list was
    /// opened in the meantime.
    fn add_songs(&self, ticket: u64, rows: Vec<Item>, anew: bool) -> bool {
        let latest = self.latest_list.clone();
        if latest.load(SeqCst) != ticket {
            return false;
        }
        self.ui(move |w| {
            if latest.load(SeqCst) != ticket {
                return;
            }
            let count = rows.iter().filter(|r| matches!(r, Item::Song(_))).count() as i32;
            let songs = rows.into_iter().map(Song::from);
            if GALLERY.with_borrow_mut(|g| std::mem::take(&mut g.outdated)) || anew {
                replace_songs(&w, songs.collect());
            } else if let Some(model) = w.get_songs().as_any().downcast_ref::<VecModel<Song>>() {
                model.extend(songs);
                w.set_songs_total(w.get_songs_total() + count);
            }
            w.invoke_view_changed();
        });
        true
    }

    fn end_list(&self, ticket: u64, result: Result<(), ApiError>) {
        if self.latest_list.load(SeqCst) != ticket {
            return;
        }
        let latest = self.latest_list.clone();
        let unlisted = matches!(result, Err(ApiError::NotListed));
        self.ui(move |w| {
            if latest.load(SeqCst) != ticket {
                return;
            }
            w.set_loading(false);
            w.set_unlisted(unlisted);
            // The request failed before any song came: drop the previous list.
            if GALLERY.with_borrow_mut(|g| std::mem::take(&mut g.outdated)) {
                replace_songs(&w, Vec::new());
            }
        });
        match result {
            Ok(()) | Err(ApiError::NotListed) => {}
            Err(e) => self.report(e),
        }
    }

    /// `first` is the song it starts with, if that is known.
    fn play(&self, start: Start, first: String, shuffle: bool) {
        let ticket = self.latest_play.fetch_add(1, SeqCst) + 1;
        let turn = self.hope(Hope::Start(first));
        self.background(move |app| {
            if let Err(e) = app.play_now(ticket, turn, &start, shuffle) {
                app.give_up();
                app.report(e);
            } else {
                app.message(String::new());
            }
        });
    }

    /// Nothing else was started since, and nothing paused.
    fn is_wanted(&self, ticket: u64, turn: u64) -> bool {
        self.latest_play.load(SeqCst) == ticket && self.hopes.lock().unwrap().is_current(turn)
    }

    /// Spotify ignores songs and Play for a device that has not been woken up.
    /// Waits, so it must not run on the window's thread.
    fn wake_player(&self) {
        if !self.state.lock().unwrap().active {
            let _ = self.commands.send(Command::Activate);
            wait_until(ACTIVATE_LIMIT, || self.state.lock().unwrap().active);
        }
    }

    fn play_now(&self, ticket: u64, turn: u64, start: &Start, shuffle: bool) -> Result<(), ApiError> {
        match self.controls() {
            Controls::Here => {}
            Controls::Files => {
                self.tell(Command::Pause);
                wait_until(SILENCE_LIMIT, || !self.file_state.lock().unwrap().playing);
            }
            Controls::Remote(device) => {
                if shuffle {
                    self.api.control(&Command::Shuffle(true), &device.id).map_err(|e| remote::gone(e, &device.name))?;
                }
                if self.is_wanted(ticket, turn) {
                    self.api.play(&device.id, start).map_err(|e| remote::gone(e, &device.name))?;
                    let _ = self.remote.send(remote::Order::Look);
                }
                return Ok(());
            }
        }
        self.wake_player();
        let find = || self.api.find_here(DEVICE_NAME)?.ok_or_else(unseen);
        let device = self.api.here().map_or_else(find, Ok)?;
        if !self.is_wanted(ticket, turn) {
            return Ok(());
        }
        if shuffle {
            let _ = self.commands.send(Command::Shuffle(true));
        }
        self.spotify_start.store(now_ms(), SeqCst);
        match self.api.play(&device, start) {
            // The player came back with another address.
            Err(ApiError::NotFound) => self.api.play(&find()?, start)?,
            other => other?,
        }
        self.take_over();
        // Paused while Spotify was still starting the song.
        if self.latest_play.load(SeqCst) == ticket && self.hopes.lock().unwrap().wants_silence() {
            self.tell(Command::Pause);
        }
        Ok(())
    }

    /// Asks Windows and Spotify what there is to play on, then opens the menu.
    fn show_outputs(&self) {
        self.background(|app| {
            let (sender, devices) = channel();
            app.background(move |app| _ = sender.send(app.api.devices()));
            let found = outputs::list();
            let remote = match app.controls() {
                Controls::Remote(device) => Some(device),
                _ => None,
            };
            let chosen = app.output.get();
            let missing = chosen.clone().filter(|id| found.iter().all(|o| o.id != *id));
            let here = |id: Option<String>, name: String| SoundOutput {
                chosen: remote.is_none() && id == chosen,
                id: id.unwrap_or_default().into(),
                name: name.into(),
                ..SoundOutput::default()
            };
            let heading = |name: &str| SoundOutput { name: name.into(), heading: true, ..SoundOutput::default() };
            let mut entries = vec![here(None, "Same as Windows".into())];
            entries.extend(found.into_iter().map(|o| here(Some(o.id), o.name)));
            // Until it is back, sound goes where Windows sends it.
            entries.extend(missing.map(|id| here(Some(id), "Your choice (not connected)".into())));

            let (devices, hint) = match devices.recv_timeout(DEVICES_LIMIT) {
                Ok(Ok(devices)) => (devices, "To see a phone or TV here, open Spotify on it"),
                Ok(Err(e)) => {
                    app.report(e);
                    (Vec::new(), "Spotify's devices could not be loaded")
                }
                Err(_) => (Vec::new(), "Spotify is slow. Open this menu again"),
            };
            let mut others: Vec<_> = devices.into_iter().filter(|d| d.name != DEVICE_NAME).collect();
            others.extend(remote.clone().filter(|r| others.iter().all(|d| d.id != r.id)));
            entries.push(heading(match others.len() {
                0 => hint,
                _ => "Spotify on another device",
            }));
            entries.extend(others.into_iter().map(|device| SoundOutput {
                chosen: remote.as_ref().is_some_and(|r| r.id == device.id),
                id: device.id.into(),
                name: device.name.into(),
                remote: true,
                ..SoundOutput::default()
            }));
            app.ui(move |w| {
                w.set_outputs(Rc::new(VecModel::from(entries)).into());
                w.set_menu_opened(w.get_menu_opened() + 1);
            });
        });
    }

    /// Moves both players to another output of this computer. Music that plays
    /// goes on there, also when it comes from another device.
    fn choose_output(&self, id: Option<String>) {
        self.background(|app| {
            let _change = app.output_change.lock().unwrap();
            if app.output.get() != id {
                if let Err(e) = app.output.set(id) {
                    app.message(format!("Could not remember this sound output: {e}"));
                }
                let _ = app.orders.send(Order::Reopen);
                let _ = app.chimes.send(chime::Order::Reopen);
                app.restart_player();
            }
            if matches!(app.controls(), Controls::Remote(_)) {
                if let Err(e) = app.fetch_music() {
                    app.report(e);
                }
            }
        });
    }

    /// Brings the music back from another device.
    fn fetch_music(&self) -> Result<(), ApiError> {
        let mut device = None;
        let deadline = Instant::now() + ACTIVATE_LIMIT;
        while device.is_none() && Instant::now() < deadline {
            device = self.api.find_here(DEVICE_NAME)?;
            if device.is_none() {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        let device = device.ok_or_else(unseen)?;
        let playing = self.api.player()?.is_some_and(|(_, state)| state.playing);
        self.api.transfer(&device, playing)?;
        self.take_over();
        self.message(String::new());
        Ok(())
    }

    /// Lets Spotify play on another device, which the controls then belong to.
    fn choose_device(&self, device: Device) {
        let ticket = self.latest_play.fetch_add(1, SeqCst) + 1;
        self.background(move |app| {
            let _change = app.output_change.lock().unwrap();
            let state = match app.controls() {
                Controls::Remote(old) if old.id == device.id => return,
                Controls::Remote(_) => app.remote_state.lock().unwrap().clone(),
                Controls::Here => app.state.lock().unwrap().clone(),
                // Files cannot come along, so Spotify is moved as it is: paused.
                Controls::Files => {
                    let _ = app.orders.send(Order::Do(Command::Pause));
                    app.state.lock().unwrap().clone()
                }
            };
            if let Err(e) = app.api.transfer(&device.id, state.playing) {
                return app.report(remote::gone(e, &device.name));
            }
            let mut controls = app.controls.lock().unwrap();
            if app.latest_play.load(SeqCst) != ticket {
                return;
            }
            *controls = Controls::Remote(device.clone());
            let state = State { connected: true, logged_in: true, active: true, ..state };
            let _ = app.remote.send(remote::Order::Follow(device, Box::new(state)));
            drop(controls);
            app.message(String::new());
        });
    }

    /// Soloist takes an output only when it starts.
    fn restart_player(&self) {
        let ticket = self.latest_play.load(SeqCst);
        let state = || self.state.lock().unwrap();
        let before = state().clone();
        if !before.connected {
            return self.engine.restart();
        }
        if before.audible() {
            // Tells Spotify where the song stopped.
            let _ = self.commands.send(Command::Pause);
            wait_until(SILENCE_LIMIT, || !state().audible());
        }
        let position = state().position_now(now_ms());
        self.engine.restart();
        wait_until(SILENCE_LIMIT, || !state().connected);
        if !wait_until(RESTART_LIMIT, || state().logged_in) {
            return self.message("Spotify's player does not come back. Restart Pebble.".into());
        }
        // Soloist starts with a volume of its own.
        let _ = self.commands.send(Command::Volume(before.volume));
        // Meanwhile the user may have started something else.
        let unchanged = || self.latest_play.load(SeqCst) == ticket && self.controls() == Controls::Here;
        if !before.audible() || !unchanged() {
            return;
        }
        self.wake_player();
        if !unchanged() {
            return;
        }
        let _ = self.commands.send(Command::Play);
        if !wait_until(SILENCE_LIMIT, || state().audible()) {
            return self.message("The sound output changed. Start a song to go on.".into());
        }
        let now = state().clone();
        if now.uri == before.uri && now.position_now(now_ms()).abs_diff(position) > 3000 {
            let _ = self.commands.send(Command::Seek(position));
        }
    }

    fn connect_player(&self, window: &MainWindow) {
        let app = self.clone();
        window.on_show_outputs(move || app.show_outputs());
        let app = self.clone();
        window.on_choose_output(move |to| {
            if to.remote {
                app.choose_device(Device { id: to.id.into(), name: to.name.into() });
            } else {
                app.choose_output((!to.id.is_empty()).then(|| to.id.into()));
            }
        });

        // Builds a handler that turns the current state into a command.
        let on = |make: fn(&State) -> Command| {
            let app = self.clone();
            move || {
                let command = make(&app.current());
                app.chime(match command {
                    Command::Next => Sound::Skip,
                    Command::Previous => Sound::Back,
                    Command::Shuffle(false) | Command::Repeat(Repeat::Off) => Sound::Off,
                    _ => Sound::On,
                });
                if command == Command::Next {
                    skip_over_the_pond(&app.window.unwrap());
                }
                app.command(command);
            }
        };
        let app = self.clone();
        window.on_toggle_play(move || {
            app.chime(if app.current().playing { Sound::Pause } else { Sound::Play });
            if app.current().playing {
                return app.command(Command::Pause);
            }
            let turn = app.hope(Hope::Do(Command::Play));
            app.background(move |app| {
                if app.controls() == Controls::Here {
                    app.wake_player();
                }
                // Not if it was paused again meanwhile.
                if app.hopes.lock().unwrap().is_current(turn) {
                    app.tell(Command::Play);
                }
            });
        });
        window.on_next(on(|_| Command::Next));
        window.on_previous(on(|_| Command::Previous));
        window.on_toggle_shuffle(on(|s| Command::Shuffle(!s.shuffle)));
        window.on_cycle_repeat(on(|s| {
            Command::Repeat(match s.repeat {
                Repeat::Off => Repeat::Context,
                Repeat::Context => Repeat::Track,
                Repeat::Track => Repeat::Off,
            })
        }));

        let app = self.clone();
        window.on_seek(move |fraction| {
            let duration = app.current().duration_ms;
            if duration > 0 {
                app.command(Command::Seek((duration as f64 * fraction as f64) as u64));
                // Move at once instead of jumping back until Soloist confirms.
                app.window.unwrap().set_progress(fraction);
            }
        });

        let app = self.clone();
        window.on_song_view_changed(move || app.follow_song(&app.window.unwrap(), &app.current()));
        let app = self.clone();
        window.on_look_again(move || {
            *app.lyrics_of.lock().unwrap() = None;
            app.follow_lyrics(&app.window.unwrap(), &app.current());
        });
        let app = self.clone();
        window.on_lyrics_tick(move || show_line(&app.window.unwrap(), &app.current()));
        let app = self.clone();
        window.on_choose_line(move |index| {
            let window = app.window.unwrap();
            let Some(line) = window.get_lyrics().row_data(index as usize) else { return };
            app.command(Command::Seek(line.at as u64));
            window.set_lyrics_line(index);
        });

        let app = self.clone();
        window.on_change_volume(move |fraction| {
            app.command(Command::Volume((fraction * 100.0).round() as u8));
            app.window.unwrap().set_volume(fraction);
        });

        // Slint forgets its own `minimized` while something in the window moves.
        let weak = self.window.clone();
        window.on_minimize(move || with_system_window(&weak.unwrap(), |w| w.set_minimized(true)));

        let weak = self.window.clone();
        let before_mute = Cell::new(0.5);
        window.on_toggle_mute(move || {
            let window = weak.unwrap();
            let volume = window.get_volume();
            if volume > 0.0 {
                before_mute.set(volume);
            }
            window.invoke_change_volume(if volume > 0.0 { 0.0 } else { before_mute.get() });
        });

        let app = self.clone();
        window.on_approached(move || {
            if app.sounds.load(SeqCst) {
                let _ = app.chimes.send(chime::Order::GetReady);
            }
        });

        window
            .global::<Painter>()
            .on_sing(|text, sung, bright, dim, light| light::paint(&text, sung, bright, dim, light));
        window
            .global::<Painter>()
            .on_ripple(|age, width| Image::from_rgba8_premultiplied(pond::paint(age, width.clamp(0, 2000) as u32)));
        window.global::<Painter>().on_jar(|_, fallen, glass, width| {
            JAR.with_borrow(|jar| {
                let Some(jar) = jar else { return Image::default() };
                let glass = [glass.red(), glass.green(), glass.blue()];
                Image::from_rgba8_premultiplied(jar.paint(fallen, glass, width.clamp(0, 2000) as u32))
            })
        });
        window.global::<Painter>().on_sign(|paused, press, color, size| {
            Image::from_rgba8_premultiplied(sign::paint(paused, press, color, size.clamp(0, 1000) as u32))
        });

        let app = self.clone();
        window.on_tick(move || {
            let window = app.window.unwrap();
            let state = app.current();
            show_position(&window, &state);
            app.follow_song(&window, &state);
            // The window was moved to a screen with another scaling.
            if window.get_shown() && GALLERY.with_borrow(|g| g.scale) != window.window().scale_factor() {
                paint_backdrop(&window, false);
            }
        });
    }

    fn connect_tray(&self, window: &MainWindow, tray: &Tray) {
        let weak = self.window.clone();
        tray.on_open(move || reveal(weak.unwrap()));
        let weak = self.window.clone();
        tray.on_toggle_play(move || weak.unwrap().invoke_toggle_play());
        let weak = self.window.clone();
        tray.on_next(move || weak.unwrap().invoke_next());
        let app = self.clone();
        tray.on_sign_out(move || {
            let window = app.window.unwrap();
            if app.api.has_sign_in() {
                window.set_message(SharedString::new());
                window.set_page(Page::SignOut);
            }
            reveal(window);
        });
        tray.on_quit(|| {
            let _ = slint::quit_event_loop();
        });

        let weak = self.window.clone();
        window.window().on_close_requested(move || {
            let window = weak.unwrap();
            if window.get_page() == Page::SignOut || (window.get_page() == Page::SignIn && window.get_signed_in()) {
                window.invoke_stay_signed_in();
            }
            if window.get_page() == Page::Player {
                window.set_shown(false);
                window.invoke_song_view_changed();
                window.invoke_view_changed();
                paint_backdrop(&window, false);
            } else {
                let _ = slint::quit_event_loop();
            }
            CloseRequestResponse::HideWindow
        });
    }
}

/// Brings the window back, on top of other programs.
fn reveal(window: MainWindow) {
    window.set_shown(true);
    let _ = window.show();
    window.window().set_minimized(false);
    window.invoke_tick();
    window.invoke_view_changed();
    paint_backdrop(&window, false);
    dress_window(&window);
    with_system_window(&window, |w| w.focus_window());
}

/// Runs the action as soon as Windows has created the window, which happens
/// some time after it is shown.
fn with_system_window(window: &MainWindow, action: impl FnOnce(&winit::window::Window) + 'static) {
    let window = window.clone_strong();
    let _ = slint::spawn_local(async move {
        if let Ok(system_window) = window.window().winit_window().await {
            action(&system_window);
        }
    });
}

thread_local! {
    /// Shows the state again when a hope is over.
    static NEXT_CHANGE: slint::Timer = slint::Timer::default();
    /// The window in the theme that is just being left, and where the new one
    /// spreads from.
    static OLD_THEME: RefCell<Option<(SharedPixelBuffer<Rgba8Pixel>, [f32; 2])>> = const { RefCell::new(None) };
}

/// The window has no frame, but Windows still gives it round corners, a shadow
/// and a thin edge, which follows the theme.
fn dress_window(window: &MainWindow) {
    let theme = match window.global::<Theme>().get_light() {
        true => winit::window::Theme::Light,
        false => winit::window::Theme::Dark,
    };
    with_system_window(window, move |w| {
        w.set_theme(Some(theme));
        w.set_undecorated_shadow(true);
        w.set_corner_preference(CornerPreference::Round);
    });
}

/// Covers and which rows hold them. Lives on the window's thread.
#[derive(Default)]
struct Gallery {
    cache: Cache,
    songs: Range<usize>,
    playlists: Range<usize>,
    backdrop: glass::Backdrop,
    /// The cover in the large view, and the size it was last fitted to.
    large: Option<(DynamicImage, u32)>,
    /// Lets go of the last large cover once the new one hides it.
    large_blend: slint::Timer,
    /// Counts the painted backdrops, so an old timer never frees a new one.
    painted: u64,
    last_blend: Option<Instant>,
    /// The screen scaling the backdrop was painted for.
    scale: f32,
    /// The songs on screen belong to the previous list.
    outdated: bool,
}

/// Lets a pebble skip over the water, from the bar into the distance.
fn skip_over_the_pond(window: &MainWindow) {
    let bar = window.get_bar();
    let from = [bar.x + bar.width / 2.0 + 47.0, bar.y - 64.0];
    touch_the_pond(pond::skip(from, [bar.width * 0.36, -bar.y * 0.52]));
}

/// Shows ripples, and nothing any more once they are gone.
fn touch_the_pond(touches: Vec<pond::Touch>) {
    POND.with(|(model, timer)| {
        if model.row_count() + touches.len() > MOST_TOUCHES {
            return;
        }
        let ms = |seconds: f32| (seconds * 1000.0) as i64;
        model.extend(touches.into_iter().map(|t| {
            let (to, time) = t.next.unwrap_or_default();
            Touch {
                x: t.at[0],
                y: t.at[1],
                width: t.width,
                strength: t.strength,
                delay: ms(t.delay),
                goes_on: t.next.is_some(),
                to_x: to[0],
                to_y: to[1],
                time: ms(time),
            }
        }));
        let longest = pond::LASTS + pond::TOUCHES[pond::TOUCHES.len() - 1] + 0.1;
        timer.start(slint::TimerMode::SingleShot, Duration::from_secs_f32(longest), || {
            POND.with(|(model, _)| model.set_vec(Vec::new()));
        });
    });
}

/// A song that was heard to its end leaves a pebble in the jar.
fn fill_jar(window: &MainWindow, state: &State) {
    let old = LAST_STATE.with(|last| last.replace(state.clone()));
    if jar::finished(&old, state, now_ms()) {
        // Its cover is still the one that is shown.
        let color = GALLERY.with_borrow(|g| g.backdrop.stone());
        JAR.with_borrow_mut(|jar| jar.iter_mut().for_each(|jar| jar.add(color)));
        window.set_jar_empty(false);
        window.set_jar_number(window.get_jar_number() + 1);
    }
    if state.uri != old.uri && !state.uri.is_empty() && !old.uri.is_empty() {
        let bar = window.get_bar();
        let at = [bar.x + 44.0, bar.y + 44.0];
        touch_the_pond(vec![pond::Touch { at, width: 460.0, strength: 0.8, ..Default::default() }]);
    }
}

thread_local! {
    static JAR: RefCell<Option<Jar>> = const { RefCell::new(None) };
    /// What was shown before.
    static LAST_STATE: RefCell<State> = RefCell::default();
    static POND: (Rc<VecModel<Touch>>, slint::Timer) = Default::default();
    /// The media controls of Windows. `Some(None)` if it has none for Pebble.
    static SYSTEM: RefCell<Option<Option<media::Controls>>> = const { RefCell::new(None) };
    static GALLERY: RefCell<Gallery> = RefCell::default();
}

/// Paints the background with its glass. A new cover blends in; after resizing
/// the old picture is simply replaced. A hidden window keeps none.
fn paint_backdrop(window: &MainWindow, blend: bool) {
    if !window.get_shown() {
        window.set_first_backdrop(Backdrop::default());
        window.set_second_backdrop(Backdrop::default());
        return;
    }
    let size = window.window().size();
    let scale = window.window().scale_factor();
    window.set_scale(scale);
    let place = |pane: Pane| glass::Pane {
        x: pane.x * scale,
        y: pane.y * scale,
        width: pane.width * scale,
        height: pane.height * scale,
        radius: pane.radius * scale,
    };
    let panes = match window.get_page() {
        Page::Player if window.get_now_open() => vec![place(window.get_bar())],
        Page::Player => vec![place(window.get_sidebar()), place(window.get_bar())],
        _ => Vec::new(),
    };
    let light = window.global::<Theme>().get_light();
    let picture = GALLERY.with_borrow(|g| glass::paint(&g.backdrop, light, size.width, size.height, scale, &panes));
    let end = |pane: Pane, upwards| Image::from_rgba8(glass::fade(&picture, place(pane), upwards));
    let backdrop = Backdrop {
        songs_end: end(window.get_songs_end(), false),
        playlists_end: end(window.get_playlists_end(), false),
        lyrics_top: end(window.get_lyrics_top(), true),
        picture: Image::from_rgb8(picture.clone()),
    };
    let second = window.get_second_in_front() != blend;
    // While an earlier blend still shows some of the other slot, both get the
    // (shared) picture. Otherwise one is enough, and faster to draw.
    let both = !blend && GALLERY.with_borrow(|g| g.last_blend.is_some_and(|start| start.elapsed() < BLEND_TIME));
    if second || both {
        window.set_second_backdrop(backdrop.clone());
    }
    if !second || both {
        window.set_first_backdrop(backdrop);
    }
    window.set_second_in_front(second);
    fit_large_cover(window);
    let number = GALLERY.with_borrow_mut(|g| {
        g.painted += 1;
        if blend {
            g.last_blend = Some(Instant::now());
        }
        g.scale = scale;
        g.painted
    });
    // Empty the slot in the back once it is no longer seen.
    let weak = window.as_weak();
    slint::Timer::single_shot(BLEND_TIME, move || {
        let Some(window) = weak.upgrade() else { return };
        if GALLERY.with_borrow(|g| g.painted) != number {
            return;
        }
        if second {
            window.set_first_backdrop(Backdrop::default());
        } else {
            window.set_second_backdrop(Backdrop::default());
        }
    });
}

/// Colors the buttons and bars like the cover.
fn show_accents(window: &MainWindow, softly: bool) {
    let light = window.global::<Theme>().get_light();
    let accents = GALLERY.with_borrow(|g| g.backdrop.accents(light));
    let [accent, text, glass] = accents.map(|[r, g, b]| Color::from_rgb_u8(r, g, b));
    window.invoke_tint(accent, text, glass, softly);
}

/// Puts the new cover into the large view, over the last one.
fn show_large_cover(window: &MainWindow, picture: Option<DynamicImage>) {
    let last = if picture.is_some() { window.get_large_cover() } else { Image::default() };
    GALLERY.with_borrow_mut(|g| g.large = picture.map(|p| (p, 0)));
    fit_large_cover(window);
    if last.size().width == 0 {
        return window.set_last_large_cover(last);
    }
    window.set_last_large_cover(last);
    window.invoke_freshen();
    let weak = window.as_weak();
    let let_go = move || {
        if let Some(window) = weak.upgrade() {
            window.set_last_large_cover(Image::default());
        }
    };
    // Starts over when songs change quickly.
    GALLERY.with_borrow(|g| g.large_blend.start(slint::TimerMode::SingleShot, BLEND_TIME, let_go));
}

/// Draws the large cover for the size it has now, unless that is done.
fn fit_large_cover(window: &MainWindow) {
    let side = (window.get_now_cover().width * window.window().scale_factor()).round() as u32;
    GALLERY.with_borrow_mut(|g| match &mut g.large {
        Some((_, done)) if *done == side => {}
        Some((picture, done)) => {
            *done = side;
            window.set_large_cover(Image::from_rgb8(covers::fit(picture, side)));
            window.set_has_large_cover(true);
        }
        None => {
            window.set_has_large_cover(false);
            window.set_large_cover(Image::default());
        }
    });
}

/// Closes what lies over the lists.
fn show_lists(window: &MainWindow) {
    window.set_lyrics_open(false);
    window.set_now_open(false);
}

trait HasCover: Clone + 'static {
    fn url(&self) -> &str;
    fn has_cover(&self) -> bool;
    fn set(&mut self, cover: Option<Image>);
}

macro_rules! has_cover {
    ($($row:ty),*) => {$(
        impl HasCover for $row {
            fn url(&self) -> &str {
                &self.cover_url
            }
            fn has_cover(&self) -> bool {
                self.has_cover
            }
            fn set(&mut self, cover: Option<Image>) {
                self.has_cover = cover.is_some();
                self.cover = cover.unwrap_or_default();
            }
        }
    )*};
}
has_cover!(Song, PlaylistEntry);

impl From<Item> for Song {
    fn from(item: Item) -> Self {
        match item {
            Item::Song(t) => Song {
                kind: RowKind::Song,
                title: t.title.into(),
                artist: t.artist.into(),
                people: api::pack(&t.artists).into(),
                album: t.album.into(),
                album_id: t.album_id.into(),
                length: clock(t.duration_ms).into(),
                uri: t.uri.into(),
                position: t.position as i32,
                cover_url: t.cover_url.into(),
                ..Default::default()
            },
            Item::Album(a) => Song {
                kind: RowKind::Album,
                title: a.name.into(),
                artist: a.details.into(),
                album_id: a.id.into(),
                cover_url: a.cover_url.into(),
                ..Default::default()
            },
            Item::Artist(a, cover_url) => Song {
                kind: RowKind::Artist,
                title: a.name.into(),
                artist: "Artist".into(),
                uri: a.id.into(),
                cover_url: cover_url.into(),
                ..Default::default()
            },
            // Playlists have a list of their own.
            Item::Playlist(Playlist { name: title, .. }) | Item::Heading(title) => {
                Song { kind: RowKind::Heading, title: title.into(), ..Default::default() }
            }
        }
    }
}

fn copies_of(window: &MainWindow, uri: &str) -> usize {
    window.get_songs().iter().filter(|s| s.uri == uri).count()
}

/// Shows what plays next. The list stays where it was scrolled to.
fn show_upcoming(window: &MainWindow, upcoming: Vec<Upcoming>) {
    let songs = window.get_songs();
    let Some(model) = songs.as_any().downcast_ref::<VecModel<Song>>() else { return };
    let (queued, others): (Vec<_>, Vec<_>) = upcoming.into_iter().partition(|u| u.queued);
    let mut rows = Vec::new();
    for (heading, songs) in [("In your queue", queued), ("Next up", others)] {
        if !songs.is_empty() {
            rows.push(Item::Heading(heading.into()));
            rows.extend(songs.into_iter().map(|u| Item::Song(u.track)));
        }
    }
    let first = GALLERY.with_borrow_mut(|g| std::mem::take(&mut g.outdated));
    // Covers that are there already do not vanish.
    let mut known: Vec<Song> = model.iter().filter(|s| s.has_cover).collect();
    let mut row = |item: Item| {
        let song = Song::from(item);
        match known.iter().position(|k| k.cover_url == song.cover_url) {
            Some(place) => Song { cover: known[place].cover.clone(), has_cover: true, ..song },
            None => song,
        }
    };
    let rows: Vec<Song> = rows.into_iter().map(&mut row).collect();
    known.clear();
    window.set_loading(false);
    window.set_songs_total(rows.iter().filter(|s| s.kind == RowKind::Song).count() as i32);
    let same = |a: &Song, b: &Song| (a.kind, &a.uri, &a.title, a.position) == (b.kind, &b.uri, &b.title, b.position);
    if !first && model.row_count() == rows.len() && model.iter().zip(&rows).all(|(a, b)| same(&a, b)) {
        return;
    }
    model.set_vec(rows);
    GALLERY.with_borrow_mut(|g| g.songs = 0..0);
    window.invoke_view_changed();
}

fn remove_song(window: &MainWindow, uri: &str) {
    let songs = window.get_songs();
    let Some(model) = songs.as_any().downcast_ref::<VecModel<Song>>() else { return };
    // A playlist can hold a song more than once, and Spotify takes out them all.
    let mut gone = 0;
    let mut index = 0;
    while let Some(song) = model.row_data(index) {
        if song.uri == uri {
            model.remove(index);
            gone += 1;
            continue;
        }
        // Clicking a row sends its place in the list to Spotify.
        if gone > 0 && song.kind == RowKind::Song {
            model.set_row_data(index, Song { position: song.position - gone, ..song });
        }
        index += 1;
    }
    if gone > 0 {
        window.set_songs_total(window.get_songs_total() - gone);
        window.invoke_view_changed();
    }
}

fn replace_songs(window: &MainWindow, songs: Vec<Song>) {
    let count = songs.iter().filter(|s| s.kind == RowKind::Song).count() as i32;
    if let Some(model) = window.get_songs().as_any().downcast_ref::<VecModel<Song>>() {
        model.set_vec(songs);
    }
    window.set_songs_total(count);
    GALLERY.with_borrow_mut(|g| g.songs = 0..0);
    window.set_list_number(window.get_list_number().wrapping_add(1));
}

fn replace_playlists(window: &MainWindow, entries: Vec<PlaylistEntry>) {
    if let Some(model) = window.get_playlists().as_any().downcast_ref::<VecModel<PlaylistEntry>>() {
        model.set_vec(entries);
    }
    GALLERY.with_borrow_mut(|g| g.playlists = 0..0);
}

/// Gives the rows on screen their covers, takes them from all others and asks
/// for the missing ones. A hidden window keeps none.
fn show_covers(window: &MainWindow, loader: &Loader) {
    GALLERY.with_borrow_mut(|gallery| {
        let Gallery { cache, songs, playlists, .. } = gallery;
        if !window.get_shown() {
            fill_rows(&window.get_songs(), 0..0, songs, 0, cache);
            fill_rows(&window.get_playlists(), 0..0, playlists, 0, cache);
            window.set_has_list_cover(false);
            window.set_list_cover(Image::default());
            cache.clear();
            return loader.want(Vec::new());
        }
        let scale = window.window().scale_factor();
        let size = (ROW_COVER * scale).round() as u32;
        let mut wanted = Vec::new();

        let entries = window.get_playlists();
        let url = window.get_list_cover_url();
        if !url.is_empty() {
            let cover = Cover { url: url.into(), size: (LIST_COVER * scale).round() as u32 };
            match cache.get(&cover) {
                Some(image) => {
                    window.set_has_list_cover(image.is_some());
                    window.set_list_cover(image.unwrap_or_default());
                }
                None => wanted.push(cover),
            }
        }
        let rows = around(window.get_first_song(), window.get_song_count());
        wanted.extend(fill_rows(&window.get_songs(), rows, songs, size, cache));
        let rows = around(window.get_first_playlist(), window.get_playlist_count());
        wanted.extend(fill_rows(&entries, rows, playlists, size, cache));
        loader.want(wanted);
    });
}

fn around(first: i32, count: i32) -> Range<usize> {
    let first = first.max(0) as usize;
    first.saturating_sub(SPARE_ROWS)..first + count.max(0) as usize + SPARE_ROWS
}

/// Returns the covers that still have to be loaded.
fn fill_rows<T: HasCover>(
    model: &ModelRc<T>,
    rows: Range<usize>,
    filled: &mut Range<usize>,
    size: u32,
    cache: &mut Cache,
) -> Vec<Cover> {
    let rows = rows.start..rows.end.min(model.row_count());
    for index in std::mem::replace(filled, rows.clone()).filter(|i| !rows.contains(i)) {
        if let Some(mut row) = model.row_data(index).filter(HasCover::has_cover) {
            row.set(None);
            model.set_row_data(index, row);
        }
    }
    let mut missing = Vec::new();
    for index in rows {
        let Some(mut row) = model.row_data(index).filter(|r| !r.has_cover() && !r.url().is_empty()) else { continue };
        let cover = Cover { url: row.url().to_owned(), size };
        match cache.get(&cover) {
            Some(Some(image)) => {
                row.set(Some(image));
                model.set_row_data(index, row);
            }
            Some(None) => {}
            None => missing.push(cover),
        }
    }
    missing
}

fn unseen() -> ApiError {
    ApiError::Other("Spotify does not see Pebble yet. Try again in a moment.".into())
}

/// Returns false if it took too long.
fn wait_until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !done() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// Puts the songs in random order.
fn mix<T>(items: &mut [T]) {
    for i in (1..items.len()).rev() {
        let random = getrandom::u64().unwrap_or_else(|_| now_ms());
        items.swap(i, (random % (i as u64 + 1)) as usize);
    }
}

fn show_in_tray(tray: &Tray, state: &State) {
    tray.set_ready(state.connected && state.logged_in);
    tray.set_playing(state.playing);
    tray.set_song(match state.title.as_str() {
        "" => SharedString::new(),
        // Windows cuts longer tooltips off.
        title => format!("{title} - {}", state.artist).chars().take(100).collect::<String>().into(),
    });
}

fn show(window: &MainWindow, state: &State) {
    window.set_ready(state.connected && state.logged_in);
    window.set_notice(
        match (state.connected, state.logged_in) {
            (false, _) => "Starting the player...",
            (true, false) => "Choose Pebble in the Spotify app",
            _ => "",
        }
        .into(),
    );
    window.set_track_title(state.title.as_str().into());
    window.set_track_uri(state.uri.as_str().into());
    window.set_artist(state.artist.as_str().into());
    window.set_track_people(state.people.as_str().into());
    window.set_is_file(files::path_of(&state.uri).is_some());
    window.set_playing(state.playing);
    window.set_shuffle(state.shuffle);
    window.set_repeat(match state.repeat {
        Repeat::Off => 0,
        Repeat::Context => 1,
        Repeat::Track => 2,
    });
    window.set_volume(state.volume as f32 / 100.0);
    window.set_total(clock(state.duration_ms).into());
    show_position(window, state);
}

/// The note stands in place of the lines while there are none.
fn show_lyrics(window: &MainWindow, lyrics: Lyrics, note: &str) {
    window.set_lyrics_line(-1);
    window.set_lyrics_synced(lyrics.synced);
    window.set_lyrics_online(lyrics.online);
    window.set_lyrics_failed(false);
    window.set_lyrics_note(note.into());
    window.set_lyrics_sung(0.0);
    let song = light::Song::new(lyrics.lines, lyrics.synced);
    let lines = song.lines().iter();
    let lines = lines.map(|l| LyricLine { at: l.at_ms.min(i32::MAX as u64) as i32, text: l.text.as_str().into() });
    window.set_lyrics(Rc::new(VecModel::from_iter(lines)).into());
    SONG.set(song);
    window.set_lyrics_number(window.get_lyrics_number().wrapping_add(1));
}

thread_local! {
    /// The lyrics on the screen.
    static SONG: RefCell<light::Song> = RefCell::default();
}

/// Lights the line that is sung now, as far as it has been sung.
fn show_line(window: &MainWindow, state: &State) {
    if !window.get_lyrics_synced() {
        return;
    }
    let position = state.position_now(now_ms());
    let (line, sung) = SONG.with_borrow(|song| {
        let line = lyrics::current(song.lines().iter().map(|l| l.at_ms), position + LYRICS_LEAD);
        (line, line.map_or(0.0, |l| song.sung(l, position + LIGHT_LEAD)))
    });
    let line = line.map_or(-1, |l| l as i32);
    // The player corrects its position now and then; the light does not flicker.
    let back = window.get_lyrics_sung() - sung;
    if line != window.get_lyrics_line() || !(0.0..3.0).contains(&back) {
        window.set_lyrics_line(line);
        window.set_lyrics_sung(sung);
    }
}

fn show_position(window: &MainWindow, state: &State) {
    show_line(window, state);
    let position = state.position_now(now_ms());
    window.set_elapsed(clock(position).into());
    window.set_progress(if state.duration_ms > 0 { position as f32 / state.duration_ms as f32 } else { 0.0 });
}

fn clock(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn song_link(uri: &str) -> Option<String> {
    let id = uri.strip_prefix("spotify:track:")?;
    let plain = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
    plain.then(|| format!("https://open.spotify.com/track/{id}"))
}

/// Follows the current song: its cover, and the background made from it.
fn load_current_cover(queue: Receiver<String>, app: &App) {
    let agent = covers::agent();
    while let Ok(mut url) = queue.recv() {
        // Skipping quickly through songs: only the newest cover matters.
        while let Ok(newer) = queue.try_recv() {
            url = newer;
        }
        let cover = Cover { url, size: COVER_SIZE };
        let pixels = if cover.url.is_empty() { None } else { covers::fetch(&agent, &cover) };
        let backdrop = pixels.as_ref().map(glass::Backdrop::new).unwrap_or_default();
        let packed = pixels.as_ref().and_then(media::pack);
        app.ui(move |window| {
            SYSTEM.with_borrow(|system| {
                if let Some(Some(controls)) = system {
                    let _ = controls.show_cover(packed.as_ref());
                }
            });
            window.set_has_cover(pixels.is_some());
            GALLERY.with_borrow_mut(|g| g.backdrop = backdrop);
            paint_backdrop(&window, true);
            show_accents(&window, true);
            window.set_last_cover(window.get_cover());
            window.set_cover(pixels.map(Image::from_rgb8).unwrap_or_default());
            window.invoke_freshen_cover();
        });
    }
}

/// Follows the current song in the large view.
fn load_large_cover(queue: Receiver<String>, app: &App) {
    let agent = covers::agent();
    while let Ok(mut url) = queue.recv() {
        while let Ok(newer) = queue.try_recv() {
            url = newer;
        }
        let picture = covers::fetch_large(&agent, &url);
        let shown = app.shown_large_cover.clone();
        app.ui(move |window| {
            if shown.lock().unwrap().as_ref() == Some(&url) {
                show_large_cover(&window, picture);
            }
        });
    }
}

/// Finds the words of the songs that are played while the lyrics are open.
fn load_lyrics(queue: Receiver<State>, app: &App) {
    while let Ok(mut song) = queue.recv() {
        while let Ok(newer) = queue.recv_timeout(LYRICS_DELAY) {
            song = newer;
        }
        let key = Some(key_of(&song));
        let wanted = || *app.lyrics_of.lock().unwrap() == key;
        if !wanted() {
            continue;
        }
        let found = app.lyrics.find(&song, wanted);
        let shown = app.lyrics_of.clone();
        let app = app.clone();
        app.clone().ui(move |w| {
            if *shown.lock().unwrap() != key {
                return;
            }
            match found {
                Ok(Found::Words(lyrics)) => show_lyrics(&w, lyrics, ""),
                Ok(Found::Instrumental) => show_lyrics(&w, Lyrics::default(), "This song has no words."),
                Ok(Found::Nothing) => show_lyrics(&w, Lyrics::default(), "No lyrics found for this song."),
                Err(Problem::Unwanted) => return,
                Err(problem) => {
                    let busy = problem == Problem::Busy;
                    let note =
                        if busy { "lrclib.net is busy. Try again in a minute." } else { "Could not reach lrclib.net." };
                    show_lyrics(&w, Lyrics::default(), note);
                    w.set_lyrics_failed(true);
                }
            }
            show_line(&w, &app.current());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{around, clock, mix, song_link};

    #[test]
    fn formats_times() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(65_999), "1:05");
        assert_eq!(clock(3_600_000), "60:00");
    }

    #[test]
    fn mixing_keeps_every_song() {
        let mut songs: Vec<u32> = (0..200).collect();
        mix(&mut songs);
        assert!(!songs.is_sorted());
        songs.sort();
        assert!(songs.into_iter().eq(0..200));
        mix::<u32>(&mut []);
    }

    #[test]
    fn covers_are_loaded_a_little_ahead() {
        assert_eq!(around(0, 10), 0..16);
        assert_eq!(around(100, 10), 94..116);
        assert_eq!(around(-1, 0), 0..6);
    }

    #[test]
    fn links_only_to_songs() {
        assert_eq!(song_link("spotify:track:abc1").as_deref(), Some("https://open.spotify.com/track/abc1"));
        assert_eq!(song_link("spotify:track:a/../b"), None);
        assert_eq!(song_link("spotify:ad:abc"), None);
        assert_eq!(song_link(""), None);
    }
}
