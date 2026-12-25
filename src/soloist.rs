//! Client for the local WebSocket API of Spotify Soloist.

use crate::api::{self, Artist, Track};
use serde_json::{json, Value};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tungstenite::protocol::Role;
use tungstenite::{Message, WebSocket};

const RECONNECT_DELAY: Duration = Duration::from_millis(500);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
/// More of the queue is not shown.
pub const QUEUE_LIMIT: usize = 50;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Repeat {
    #[default]
    Off,
    Context,
    Track,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub connected: bool,
    pub logged_in: bool,
    /// Soloist is the device Spotify currently plays on.
    pub active: bool,
    pub uri: String,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    /// The same artists one by one, see `api::pack`.
    pub people: String,
    pub cover_url: String,
    /// The same picture for the large view.
    pub large_cover_url: String,
    pub duration_ms: u64,
    pub position_ms: u64,
    /// Wall clock time (Unix ms) at which `position_ms` was correct.
    pub position_at_ms: u64,
    pub speed: f64,
    pub volume: u8,
    pub shuffle: bool,
    pub repeat: Repeat,
}

/// A song that plays after the current one.
#[derive(Clone, Debug, PartialEq)]
pub struct Upcoming {
    pub track: Track,
    /// The user put it there.
    pub queued: bool,
}

impl State {
    /// Applies one server event. Unknown events and missing fields are ignored.
    pub fn apply(&mut self, event: &Value) {
        match event["type"].as_str().unwrap_or_default() {
            "auth_state" => {
                self.logged_in = event["logged_in"].as_bool().unwrap_or(false);
                self.set_active(&event["is_active"]);
            }
            "playback_state" => {
                self.set_active(&event["is_active"]);
                self.set_status(&event["status"]);
                self.set_item(&event["item"]);
                self.set_position(&event["position"]);
                self.set_volume(&event["volume"]);
                self.set_options(&event["options"]);
            }
            "device_changed" => self.set_active(&event["is_active"]),
            "track_changed" => self.set_item(&event["item"]),
            "playback_changed" => self.set_status(&event["status"]),
            "volume_changed" => self.set_volume(&event["volume"]),
            "options_changed" => self.set_options(&event["options"]),
            "position_sync" => self.set_position(&event["position"]),
            _ => {}
        }
    }

    /// Soloist itself plays, not another device.
    pub fn audible(&self) -> bool {
        self.active && self.playing
    }

    pub fn position_now(&self, now_ms: u64) -> u64 {
        let elapsed = now_ms.saturating_sub(self.position_at_ms) as f64 * self.speed.max(0.0);
        let position = self.position_ms.saturating_add(elapsed as u64);
        if self.duration_ms > 0 {
            position.min(self.duration_ms)
        } else {
            position
        }
    }

    fn set_active(&mut self, active: &Value) {
        if let Some(active) = active.as_bool() {
            self.active = active;
        }
    }

    fn set_status(&mut self, status: &Value) {
        if let Some(status) = status.as_str() {
            self.playing = matches!(status, "playing" | "buffering");
        }
    }

    fn set_item(&mut self, item: &Value) {
        if !item.is_object() {
            return;
        }
        // The medium cover is drawn small, so larger ones waste memory.
        let track = read_item(item, ["default", "small", "large"]);
        self.uri = track.uri;
        self.title = track.title;
        self.artist = track.artist;
        self.people = api::pack(&track.artists);
        self.duration_ms = track.duration_ms;
        self.cover_url = track.cover_url;
        self.large_cover_url =
            pick_cover(&item["decorations"]["visual_identity"]["cover"], ["large", "default", "small"]);
    }

    fn set_position(&mut self, position: &Value) {
        if let Some(ms) = position["position_ms"].as_u64() {
            self.position_ms = ms;
            self.position_at_ms = position["timestamp_ms"].as_u64().unwrap_or_else(now_ms);
            self.speed = position["speed"].as_f64().unwrap_or(0.0);
        }
    }

    fn set_volume(&mut self, volume: &Value) {
        if let Some(volume) = volume.as_u64() {
            self.volume = volume.min(100) as u8;
        }
    }

    fn set_options(&mut self, options: &Value) {
        if let Some(shuffle) = options["shuffle"].as_bool() {
            self.shuffle = shuffle;
        }
        match options["repeat"].as_str() {
            Some("off") => self.repeat = Repeat::Off,
            Some("context") => self.repeat = Repeat::Context,
            Some("track") => self.repeat = Repeat::Track,
            _ => {}
        }
    }
}

/// The song of an event, with the first of these sizes of its cover there is.
fn read_item(item: &Value, sizes: [&str; 3]) -> Track {
    let info = &item["decorations"];
    let artists: Vec<_> = info["creators"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = c["entity"]["decorations"]["identity"]["name"].as_str()?;
            Some(Artist::new(c["entity"]["uri"].as_str().unwrap_or_default(), name))
        })
        .collect();
    Track {
        title: info["identity"]["name"].as_str().unwrap_or_default().to_owned(),
        artist: api::names(&artists),
        artists,
        uri: item["uri"].as_str().unwrap_or_default().to_owned(),
        duration_ms: info["playback"]["duration_ms"].as_u64().unwrap_or(0),
        cover_url: pick_cover(&info["visual_identity"]["cover"], sizes),
        ..Track::default()
    }
}

fn read_queue(event: &Value) -> Vec<Upcoming> {
    let entries = event["upcoming"].as_array().map(Vec::as_slice).unwrap_or_default();
    let songs = entries.iter().take(QUEUE_LIMIT).filter(|e| e["item"].is_object()).enumerate();
    songs
        .map(|(position, entry)| Upcoming {
            track: Track { position, ..read_item(&entry["item"], ["small", "default", "large"]) },
            queued: entry["source"] == "queue",
        })
        .collect()
}

/// Takes the first of these sizes there is.
fn pick_cover(covers: &Value, sizes: [&str; 3]) -> String {
    let covers = covers.as_array().map(Vec::as_slice).unwrap_or_default();
    sizes
        .iter()
        .find_map(|size| covers.iter().find(|c| c["size"] == *size))
        .or_else(|| covers.first())
        .and_then(|c| c["url"].as_str())
        .filter(|url| url.starts_with("https://"))
        .unwrap_or_default()
        .to_owned()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Activate,
    Play,
    Pause,
    Next,
    Previous,
    Seek(u64),
    Volume(u8),
    Shuffle(bool),
    Repeat(Repeat),
    /// Plays this song after the current one.
    Enqueue(String),
    /// Asks what plays next.
    ListQueue,
}

impl Command {
    fn messages(self) -> Vec<Value> {
        let simple = |name: &str| vec![json!({"type": "command", "command": name})];
        let toggle = |name: &str, on: bool| json!({"type": "command", "command": name, "enabled": on});
        match self {
            Command::Activate => simple("activate"),
            Command::Enqueue(uri) => vec![json!({"type": "command", "command": "add_to_queue", "uri": uri})],
            Command::ListQueue => vec![json!({"type": "command", "command": "get_queue", "limit": QUEUE_LIMIT})],
            Command::Play => simple("play"),
            Command::Pause => simple("pause"),
            Command::Next => simple("skip_next"),
            Command::Previous => simple("skip_prev"),
            Command::Seek(ms) => vec![json!({"type": "command", "command": "seek", "position_ms": ms})],
            Command::Volume(v) => vec![json!({"type": "command", "command": "set_volume", "volume": v})],
            Command::Shuffle(on) => vec![toggle("set_shuffle", on)],
            // The API needs the mode being left to be switched off first.
            Command::Repeat(Repeat::Off) => {
                vec![toggle("set_repeat_track", false), toggle("set_repeat_context", false)]
            }
            Command::Repeat(Repeat::Context) => {
                vec![toggle("set_repeat_track", false), toggle("set_repeat_context", true)]
            }
            Command::Repeat(Repeat::Track) => {
                vec![toggle("set_repeat_context", false), toggle("set_repeat_track", true)]
            }
        }
    }
}

type Writer = Arc<Mutex<Option<WebSocket<TcpStream>>>>;

/// Runs the connection on background threads and reports every new state.
/// `data_dir` is where Soloist publishes its address.
pub fn start(
    data_dir: PathBuf,
    commands: Receiver<Command>,
    on_state: impl Fn(State) + Send + 'static,
    on_queue: impl Fn(Vec<Upcoming>) + Send + 'static,
) {
    let writer: Writer = Arc::default();

    let command_writer = writer.clone();
    std::thread::spawn(move || {
        for command in commands {
            let mut writer = command_writer.lock().unwrap();
            let Some(socket) = writer.as_mut() else { continue };
            let failed = command.messages().into_iter().any(|m| socket.send(Message::text(m.to_string())).is_err());
            if failed {
                // Closing the connection also wakes the reader, which reconnects.
                let _ = socket.get_ref().shutdown(Shutdown::Both);
                *writer = None;
            }
        }
    });

    std::thread::spawn(move || {
        let mut delay = RECONNECT_DELAY;
        loop {
            let Some(mut socket) = connect(&data_dir) else {
                std::thread::sleep(delay);
                delay = (delay * 2).min(MAX_RECONNECT_DELAY);
                continue;
            };
            delay = RECONNECT_DELAY;
            let mut state = State { connected: true, ..State::default() };
            // A second handle to the same connection lets commands be sent
            // while this thread sleeps in read(), so nothing has to poll.
            *writer.lock().unwrap() =
                socket.get_ref().try_clone().ok().map(|stream| WebSocket::from_raw_socket(stream, Role::Client, None));
            on_state(state.clone());

            while let Ok(message) = socket.read() {
                let Message::Text(text) = message else { continue };
                let Ok(event) = serde_json::from_str::<Value>(&text) else { continue };
                if event["type"] == "queue_changed" {
                    on_queue(read_queue(&event));
                    continue;
                }
                let before = state.clone();
                state.apply(&event);
                if state != before {
                    on_state(state.clone());
                }
            }
            *writer.lock().unwrap() = None;
            on_state(State::default());
            std::thread::sleep(delay);
        }
    });
}

fn connect(data_dir: &Path) -> Option<WebSocket<TcpStream>> {
    let address = read_endpoint(data_dir)?;
    let stream = TcpStream::connect_timeout(&address, HANDSHAKE_TIMEOUT).ok()?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).ok()?;
    stream.set_nodelay(true).ok()?;
    let (socket, _) = tungstenite::client(format!("ws://{address}/"), stream).ok()?;
    // Reads wait forever because a paused player sends nothing. Writes must
    // not: a frozen Soloist would otherwise block every later command.
    socket.get_ref().set_read_timeout(None).ok()?;
    socket.get_ref().set_write_timeout(Some(WRITE_TIMEOUT)).ok()?;
    Some(socket)
}

/// Soloist publishes its address in `ws.addr` and `ws.port` while it runs.
fn read_endpoint(dir: &Path) -> Option<SocketAddr> {
    let port: u16 = std::fs::read_to_string(dir.join("ws.port")).ok()?.trim().parse().ok()?;
    let ip: IpAddr = std::fs::read_to_string(dir.join("ws.addr")).ok()?.trim().parse().ok()?;
    ip.is_loopback().then(|| SocketAddr::new(ip, port))
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Value {
        json!({
            "type": "playback_state",
            "status": "playing",
            "item": {"uri": "spotify:track:1", "decorations": {
                "identity": {"name": "My Song"},
                "visual_identity": {"cover": [
                    {"url": "https://example.com/l", "size": "large"},
                    {"url": "https://example.com/d", "size": "default"}
                ]},
                "creators": [
                    {"entity": {"decorations": {"identity": {"name": "A"}}}},
                    {"entity": {"decorations": {"identity": {"name": "B"}}}}
                ],
                "playback": {"duration_ms": 210000}
            }},
            "position": {"position_ms": 45000, "timestamp_ms": 1000, "speed": 1.0},
            "volume": 65,
            "options": {"shuffle": true, "repeat": "context"}
        })
    }

    #[test]
    fn reads_a_full_snapshot() {
        let mut state = State::default();
        state.apply(&snapshot());
        assert!(state.playing && state.shuffle);
        assert_eq!((state.title.as_str(), state.artist.as_str()), ("My Song", "A, B"));
        assert_eq!(state.cover_url, "https://example.com/d");
        assert_eq!((state.volume, state.repeat), (65, Repeat::Context));
    }

    #[test]
    fn reads_the_queue() {
        let entry = |uri: &str, source: &str| json!({"uid": uri, "source": source, "item": {"uri": uri, "decorations": {"identity": {"name": uri}}}});
        let event = json!({"type": "queue_changed", "previous": [entry("p", "context")],
            "upcoming": [entry("a", "queue"), entry("b", "context"), {"uid": "x"}, entry("c", "autoplay")]});
        let queue = read_queue(&event);
        let seen: Vec<_> = queue.iter().map(|u| (u.track.title.as_str(), u.track.position, u.queued)).collect();
        assert_eq!(seen, [("a", 0, true), ("b", 1, false), ("c", 2, false)]);
        assert!(read_queue(&json!({})).is_empty());
    }

    #[test]
    fn position_advances_and_stops_at_the_end() {
        let mut state = State::default();
        state.apply(&snapshot());
        assert_eq!(state.position_now(3000), 47000);
        assert_eq!(state.position_now(10_000_000), 210000);
        assert_eq!(state.position_now(0), 45000);
        state.apply(&json!({"type": "position_sync",
            "position": {"position_ms": 50000, "timestamp_ms": 2000, "speed": 0.0}}));
        assert_eq!(state.position_now(9000), 50000);
    }

    #[test]
    fn ignores_unknown_and_incomplete_events() {
        let mut state = State::default();
        state.apply(&snapshot());
        let before = state.clone();
        for event in [json!({}), json!([]), json!({"type": "new"}), json!({"type": "volume_changed"})] {
            state.apply(&event);
        }
        assert_eq!(state, before);
    }

    #[test]
    fn rejects_covers_that_are_not_https() {
        assert_eq!(pick_cover(&json!([{"url": "file:///x", "size": "default"}]), ["default", "small", "large"]), "");
    }

    /// Plays the part of Soloist: connects, takes a command, drops the
    /// connection and expects the client to come back by itself.
    #[test]
    fn sends_commands_and_reconnects() {
        use std::sync::mpsc::channel;
        const LIMIT: Duration = Duration::from_secs(10);

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let data = std::env::temp_dir().join(format!("pebble-test-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("ws.addr"), "127.0.0.1").unwrap();
        std::fs::write(data.join("ws.port"), server.local_addr().unwrap().port().to_string()).unwrap();

        let (commands, queue) = channel();
        let (states, seen) = channel();
        let on_state = move |state| _ = states.send(state);
        start(data.clone(), queue, on_state, |_| {});
        let wait_for = |check: fn(&State) -> bool| {
            while !check(&seen.recv_timeout(LIMIT).expect("expected state never arrived")) {}
        };
        let accept = || {
            let mut client = tungstenite::accept(server.accept().unwrap().0).unwrap();
            client.get_ref().set_read_timeout(Some(LIMIT)).unwrap();
            client.send(Message::text(r#"{"type":"auth_state","logged_in":true}"#)).unwrap();
            client
        };

        let mut client = accept();
        wait_for(|s| s.connected && s.logged_in);
        commands.send(Command::Volume(30)).unwrap();
        let received: Value = serde_json::from_str(client.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(received, json!({"type": "command", "command": "set_volume", "volume": 30}));

        drop(client);
        wait_for(|s| !s.connected);
        let _client = accept();
        wait_for(|s| s.connected && s.logged_in);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn repeat_track_disables_context_first() {
        let messages = Command::Repeat(Repeat::Track).messages();
        assert_eq!(messages[0]["command"], "set_repeat_context");
        assert_eq!(messages[0]["enabled"], false);
        assert_eq!(messages[1]["enabled"], true);
    }
}
