#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod auth;
mod engine;
mod soloist;

use api::{Api, ApiError, Start, Track};
use engine::{Engine, Notice, DEVICE_NAME};
use slint::{ComponentHandle, Image, Model, Rgb8Pixel, SharedPixelBuffer, SharedString, VecModel, Weak};
use soloist::{now_ms, Command, Repeat, State};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

slint::include_modules!();

/// Covers are drawn at 60 px; this leaves room for high-DPI screens.
const COVER_SIZE: u32 = 120;
const COVER_TIMEOUT: Duration = Duration::from_secs(5);
/// How many songs are handed over when there is no playlist to play from.
const MAX_LOOSE_SONGS: usize = 100;
const ACTIVATE_LIMIT: Duration = Duration::from_secs(4);

fn main() -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    window.set_playlists(Rc::new(VecModel::<PlaylistEntry>::default()).into());
    window.set_songs(Rc::new(VecModel::<Song>::default()).into());
    show(&window, &State::default());

    // Not in AppData: programs started by packaged apps see a private copy of it.
    let root = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join(".pebble");
    let (commands, queue) = channel();
    let app = App {
        window: window.as_weak(),
        api: Arc::new(Api::new(root.clone())),
        engine: Arc::new(Engine::new(&root)),
        state: Arc::default(),
        commands,
        queue: Arc::new(Mutex::new(Some(queue))),
        latest_sign_in: Arc::default(),
        latest_list: Arc::default(),
        latest_play: Arc::default(),
    };
    app.connect_setup(&window);
    app.connect_library(&window);
    app.connect_player(&window);

    window.set_client_id(app.api.client_id().into());
    window.set_page(app.current_page());
    if app.engine.is_ready() {
        app.start_player();
    }
    if app.api.has_sign_in() {
        app.load_playlists();
        app.open_list(None, "Liked songs".into(), SharedString::new());
    }
    window.run()
}

#[derive(Clone)]
struct App {
    window: Weak<MainWindow>,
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

    fn message(&self, text: String) {
        self.ui(move |w| w.set_message(text.into()));
    }

    fn report(&self, error: ApiError) {
        if matches!(error, ApiError::SignedOut) {
            self.ui(|w| w.set_page(Page::SignIn));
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
        window.on_open_link(move |link| {
            let url = match link {
                Link::Dashboard => "https://developer.spotify.com/dashboard".to_owned(),
                Link::SoloistKey => "https://developer.spotify.com/dashboard/soloist".to_owned(),
                Link::CurrentSong => match song_link(&app.state.lock().unwrap().uri) {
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
                app.open_list(None, "Liked songs".into(), SharedString::new());
            }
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
                    w.set_message("Spotify refused this Soloist key. Click \"Get a key\", make a new one and paste it here.".into());
                }),
            });
            app.message(problem);
        });

        let (covers, cover_queue) = channel();
        self.background(move |app| load_covers(cover_queue, &app));

        let app = self.clone();
        soloist::start(self.engine.data_dir(), queue, move |new| {
            let old = std::mem::replace(&mut *app.state.lock().unwrap(), new.clone());
            if old.cover_url != new.cover_url {
                let _ = covers.send(new.cover_url.clone());
            }
            if new.logged_in && !app.engine.is_paired() {
                app.engine.mark_paired();
                let page = app.current_page();
                app.ui(move |w| w.set_page(page));
            }
            app.ui(move |w| show(&w, &new));
        });
    }

    fn connect_library(&self, window: &MainWindow) {
        let app = self.clone();
        window.on_open_liked(move || app.open_list(None, "Liked songs".into(), SharedString::new()));

        let app = self.clone();
        window.on_open_playlist(move |index| {
            let Some(window) = app.window.upgrade() else { return };
            if let Some(entry) = window.get_playlists().row_data(index as usize) {
                app.open_list(Some(entry.id.into()), entry.name, entry.uri);
            }
        });

        let app = self.clone();
        window.on_search(move |text| {
            let ticket = app.begin_list(format!("Results for \"{text}\"").into(), SharedString::new());
            app.background(move |app| {
                let result = app.api.search(&text, |tracks| app.add_songs(ticket, tracks));
                app.end_list(ticket, result);
            });
        });

        let app = self.clone();
        window.on_play_song(move |index| {
            let Some(window) = app.window.upgrade() else { return };
            let songs = window.get_songs();
            let Some(song) = songs.row_data(index as usize) else { return };
            let context = window.get_list_uri();
            app.play(if context.is_empty() {
                let uris = songs.iter().skip(index as usize).take(MAX_LOOSE_SONGS).map(|s| s.uri.into());
                Start::Tracks(uris.collect())
            } else {
                Start::Context { uri: context.into(), position: song.position as usize }
            });
        });
    }

    fn load_playlists(&self) {
        self.background(|app| match app.api.playlists() {
            Ok(playlists) => app.ui(move |w| {
                let entries: Vec<_> = playlists
                    .into_iter()
                    .map(|p| PlaylistEntry { name: p.name.into(), id: p.id.into(), uri: p.uri.into() })
                    .collect();
                if let Some(model) = w.get_playlists().as_any().downcast_ref::<VecModel<PlaylistEntry>>() {
                    model.set_vec(entries);
                }
            }),
            Err(e) => app.report(e),
        });
    }

    fn open_list(&self, playlist: Option<String>, title: SharedString, uri: SharedString) {
        let ticket = self.begin_list(title, uri);
        self.background(move |app| {
            let result = app.api.tracks(playlist.as_deref(), |tracks| app.add_songs(ticket, tracks));
            app.end_list(ticket, result);
        });
    }

    fn begin_list(&self, title: SharedString, uri: SharedString) -> u64 {
        let ticket = self.latest_list.fetch_add(1, SeqCst) + 1;
        self.ui(move |w| {
            if let Some(model) = w.get_songs().as_any().downcast_ref::<VecModel<Song>>() {
                model.set_vec(Vec::new());
            }
            w.set_list_title(title);
            w.set_list_uri(uri);
            w.set_loading(true);
            if w.get_page() == Page::Player {
                w.set_message(SharedString::new());
            }
        });
        ticket
    }

    /// Returns false when another list was opened in the meantime.
    fn add_songs(&self, ticket: u64, tracks: Vec<Track>) -> bool {
        let latest = self.latest_list.clone();
        if latest.load(SeqCst) != ticket {
            return false;
        }
        self.ui(move |w| {
            if latest.load(SeqCst) != ticket {
                return;
            }
            if let Some(model) = w.get_songs().as_any().downcast_ref::<VecModel<Song>>() {
                model.extend(tracks.into_iter().map(|t| Song {
                    title: t.title.into(),
                    artist: t.artist.into(),
                    length: clock(t.duration_ms).into(),
                    uri: t.uri.into(),
                    position: t.position as i32,
                }));
            }
        });
        true
    }

    fn end_list(&self, ticket: u64, result: Result<(), ApiError>) {
        if self.latest_list.load(SeqCst) != ticket {
            return;
        }
        self.ui(|w| w.set_loading(false));
        if let Err(e) = result {
            self.report(e);
        }
    }

    fn play(&self, start: Start) {
        let ticket = self.latest_play.fetch_add(1, SeqCst) + 1;
        self.background(move |app| {
            if let Err(e) = app.play_now(ticket, &start) {
                app.report(e);
            } else {
                app.message(String::new());
            }
        });
    }

    fn play_now(&self, ticket: u64, start: &Start) -> Result<(), ApiError> {
        // Spotify only accepts songs for a device that has been woken up.
        if !self.state.lock().unwrap().active {
            let _ = self.commands.send(Command::Activate);
            let deadline = Instant::now() + ACTIVATE_LIMIT;
            while !self.state.lock().unwrap().active && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let device = self
            .api
            .device_id(DEVICE_NAME)?
            .ok_or_else(|| ApiError::Other("Spotify does not see Pebble yet. Try again in a moment.".into()))?;
        if self.latest_play.load(SeqCst) != ticket {
            return Ok(());
        }
        self.api.play(&device, start)
    }

    fn connect_player(&self, window: &MainWindow) {
        // Builds a handler that turns the current state into a command.
        let on = |make: fn(&State) -> Command| {
            let app = self.clone();
            move || {
                let command = make(&app.state.lock().unwrap());
                let _ = app.commands.send(command);
            }
        };
        window.on_toggle_play(on(|s| if s.playing { Command::Pause } else { Command::Play }));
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
            let duration = app.state.lock().unwrap().duration_ms;
            if duration > 0 {
                let _ = app.commands.send(Command::Seek((duration as f64 * fraction as f64) as u64));
                // Move at once instead of jumping back until Soloist confirms.
                app.window.unwrap().set_progress(fraction);
            }
        });

        let app = self.clone();
        window.on_change_volume(move |fraction| {
            let _ = app.commands.send(Command::Volume((fraction * 100.0).round() as u8));
            app.window.unwrap().set_volume(fraction);
        });

        let app = self.clone();
        window.on_tick(move || show_position(&app.window.unwrap(), &app.state.lock().unwrap()));
    }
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

fn show_position(window: &MainWindow, state: &State) {
    let position = state.position_now(now_ms());
    window.set_elapsed(clock(position).into());
    window.set_progress(if state.duration_ms > 0 {
        position as f32 / state.duration_ms as f32
    } else {
        0.0
    });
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

fn load_covers(queue: Receiver<String>, app: &App) {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(COVER_TIMEOUT)).build().into();
    while let Ok(mut url) = queue.recv() {
        // Skipping quickly through songs: only the newest cover matters.
        while let Ok(newer) = queue.try_recv() {
            url = newer;
        }
        let pixels = if url.is_empty() { None } else { fetch_cover(&agent, &url) };
        app.ui(move |window| {
            window.set_has_cover(pixels.is_some());
            window.set_cover(pixels.map(Image::from_rgb8).unwrap_or_default());
        });
    }
}

fn fetch_cover(agent: &ureq::Agent, url: &str) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    let bytes = agent.get(url).call().ok()?.body_mut().read_to_vec().ok()?;
    let cover = image::load_from_memory(&bytes).ok()?.thumbnail(COVER_SIZE, COVER_SIZE).to_rgb8();
    Some(SharedPixelBuffer::clone_from_slice(cover.as_raw(), cover.width(), cover.height()))
}

#[cfg(test)]
mod tests {
    use super::{clock, song_link};

    #[test]
    fn formats_times() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(65_999), "1:05");
        assert_eq!(clock(3_600_000), "60:00");
    }

    #[test]
    fn links_only_to_songs() {
        assert_eq!(song_link("spotify:track:abc1").as_deref(), Some("https://open.spotify.com/track/abc1"));
        assert_eq!(song_link("spotify:track:a/../b"), None);
        assert_eq!(song_link("spotify:ad:abc"), None);
        assert_eq!(song_link(""), None);
    }
}
