//! The few Spotify Web API calls Pebble needs.

use crate::auth::{self, AuthError, Tokens};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

const API: &str = "https://api.spotify.com/v1/";
const TIMEOUT: Duration = Duration::from_secs(20);
const LONGEST_WAIT: u64 = 15;
/// Spotify allows ten search results per request for personal apps.
const SEARCH_PAGE: usize = 10;
const SEARCH_PAGES: usize = 3;
const LIST_PAGE: usize = 50;
/// Pages of a long list that are asked for at the same time.
const PARALLEL: usize = 4;
/// Smallest widths that still look sharp in a list and above a list.
const SMALL_COVER: u64 = 60;
const LARGE_COVER: u64 = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub uri: String,
    pub duration_ms: u64,
    /// Place in the full playlist, counting entries that cannot be shown.
    pub position: usize,
    pub cover_url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub uri: String,
    pub cover_url: String,
    pub large_cover_url: String,
}

pub enum Start {
    /// Without a position the playlist starts wherever Spotify likes.
    Context {
        uri: String,
        position: Option<usize>,
    },
    Tracks(Vec<String>),
}

#[derive(Debug)]
pub enum ApiError {
    SignedOut,
    NotFound,
    Forbidden(String),
    /// Spotify only lists the songs of the user's own playlists.
    NotListed,
    Other(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            ApiError::SignedOut => f.write_str("Please sign in to Spotify again."),
            ApiError::NotFound => f.write_str("Spotify could not find that."),
            ApiError::NotListed => f.write_str("Spotify only lists the songs of your own playlists."),
            ApiError::Forbidden(message) | ApiError::Other(message) => f.write_str(message),
        }
    }
}

pub struct Api {
    agent: ureq::Agent,
    client_file: PathBuf,
    client_id: Mutex<String>,
    tokens: Mutex<Option<Tokens>>,
}

impl Api {
    pub fn new(folder: PathBuf) -> Self {
        let client_file = folder.join("client_id.txt");
        let client_id = std::fs::read_to_string(&client_file)
            .map(|id| id.trim().to_owned())
            .ok()
            .filter(|id| auth::valid_client_id(id))
            .unwrap_or_default();
        Api {
            agent: ureq::Agent::config_builder()
                .timeout_global(Some(TIMEOUT))
                .http_status_as_error(false)
                // A redirect must not carry the token to another server.
                .max_redirects(0)
                .max_redirects_will_error(false)
                .build()
                .into(),
            client_file,
            client_id: Mutex::new(client_id),
            tokens: Mutex::new(None),
        }
    }

    pub fn client_id(&self) -> String {
        self.client_id.lock().unwrap().clone()
    }

    pub fn has_sign_in(&self) -> bool {
        !self.client_id().is_empty() && stored_refresh().is_some()
    }

    pub fn sign_in(&self, client_id: &str, cancelled: impl Fn() -> bool) -> Result<(), String> {
        let tokens = auth::sign_in(&self.agent, client_id, &cancelled).map_err(|e| match e {
            AuthError::Rejected(m) | AuthError::Other(m) => m,
        })?;
        let mut current = self.tokens.lock().unwrap();
        // Another attempt, or signing out, came first.
        if cancelled() {
            return Err("Sign-in was restarted".into());
        }
        store_refresh(&tokens.refresh)?;
        if let Some(folder) = self.client_file.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        std::fs::write(&self.client_file, client_id).map_err(|e| format!("Could not save: {e}"))?;
        *self.client_id.lock().unwrap() = client_id.to_owned();
        *current = Some(tokens);
        Ok(())
    }

    /// Forgets the sign-in. Holding the lock lets a refresh that is under way
    /// finish first, so that it cannot bring the sign-in back.
    pub fn sign_out(&self) -> Result<(), String> {
        let mut tokens = self.tokens.lock().unwrap();
        *tokens = None;
        forget_refresh()
    }

    /// Holding the lock while refreshing keeps parallel calls from doing it twice.
    fn access_token(&self, rejected: Option<&str>) -> Result<String, ApiError> {
        let mut tokens = self.tokens.lock().unwrap();
        if let Some(t) = tokens.as_ref() {
            let fresh = t.expires_at > Instant::now() + Duration::from_secs(60);
            if fresh && rejected != Some(t.access.as_str()) {
                return Ok(t.access.clone());
            }
        }
        let old = tokens.as_ref().map(|t| t.refresh.clone()).or_else(stored_refresh).ok_or(ApiError::SignedOut)?;
        match auth::refresh(&self.agent, &self.client_id(), &old) {
            Ok(new) => {
                // Still usable from memory if saving fails; the next refresh
                // tries to save again.
                let _ = store_refresh(&new.refresh);
                let access = new.access.clone();
                *tokens = Some(new);
                Ok(access)
            }
            Err(AuthError::Rejected(_)) => {
                *tokens = None;
                let _ = forget_refresh();
                Err(ApiError::SignedOut)
            }
            Err(AuthError::Other(message)) => Err(ApiError::Other(message)),
        }
    }

    fn call(&self, url: &str, query: &[(&str, &str)], body: Option<&Value>) -> Result<Value, ApiError> {
        // The token must never go to another server, whatever a reply links to.
        if !url.starts_with(API) {
            return Err(ApiError::Other("Spotify sent an unexpected link".into()));
        }
        let mut rejected: Option<String> = None;
        let mut waits = 0;
        loop {
            let token = self.access_token(rejected.as_deref())?;
            let bearer = format!("Bearer {token}");
            let result = match body {
                Some(body) => self
                    .agent
                    .put(url)
                    .query_pairs(query.iter().copied())
                    .header("Authorization", &bearer)
                    .header("Content-Type", "application/json")
                    .send(body.to_string()),
                None => self.agent.get(url).query_pairs(query.iter().copied()).header("Authorization", &bearer).call(),
            };
            let mut response = result.map_err(|e| ApiError::Other(format!("Could not reach Spotify: {e}")))?;
            let status = response.status().as_u16();
            match status {
                200..=299 => {
                    let text = response.body_mut().read_to_string().unwrap_or_default();
                    return Ok(serde_json::from_str(&text).unwrap_or_default());
                }
                401 if rejected.is_none() => rejected = Some(token),
                401 => return Err(ApiError::SignedOut),
                404 => return Err(ApiError::NotFound),
                429 => {
                    let wait = response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                        .unwrap_or(2);
                    if wait > LONGEST_WAIT || waits == 2 {
                        return Err(ApiError::Other(format!("Spotify asks to wait {wait} seconds")));
                    }
                    waits += 1;
                    std::thread::sleep(Duration::from_secs(wait + 1));
                }
                _ => {
                    let text = response.body_mut().read_to_string().unwrap_or_default();
                    let reply: Value = serde_json::from_str(&text).unwrap_or_default();
                    let reason = reply["error"]["message"].as_str().unwrap_or("no reason given");
                    let message = format!("Spotify said no ({status}): {reason}");
                    return Err(if status == 403 { ApiError::Forbidden(message) } else { ApiError::Other(message) });
                }
            }
        }
    }

    pub fn playlists(&self) -> Result<Vec<Playlist>, ApiError> {
        let mut all = Vec::new();
        let mut page = self.call(&format!("{API}me/playlists"), &[("limit", "50")], None)?;
        loop {
            all.extend(parse_playlists(&page));
            let Some(next) = page["next"].as_str().map(str::to_owned) else { return Ok(all) };
            page = self.call(&next, &[], None)?;
        }
    }

    /// Loads a playlist, or the liked songs for `None`, page by page.
    /// `on_page` returns false to stop early.
    pub fn tracks(&self, playlist: Option<&str>, mut on_page: impl FnMut(Vec<Track>) -> bool) -> Result<(), ApiError> {
        let url = match playlist {
            Some(id) => format!("{API}playlists/{id}/items"),
            None => format!("{API}me/tracks"),
        };
        let limit = LIST_PAGE.to_string();
        let load = |page: usize| {
            let start = page * LIST_PAGE;
            let reply = self.call(&url, &[("limit", &limit), ("offset", &start.to_string())], None)?;
            let items = reply["items"].as_array().map(Vec::as_slice).unwrap_or_default();
            Ok((parse_items(items, start), reply["total"].as_u64().unwrap_or(0) as usize))
        };
        let (first, total) = load(0).map_err(|e| match e {
            ApiError::Forbidden(_) | ApiError::NotFound if playlist.is_some() => ApiError::NotListed,
            other => other,
        })?;
        if !on_page(first) {
            return Ok(());
        }
        in_order(1..total.div_ceil(LIST_PAGE), |page| load(page).map(|(tracks, _)| tracks), on_page)
    }

    /// Asks for more results only when `thorough`, to go easy on Spotify's
    /// request limit while the user is still typing.
    pub fn search(
        &self,
        text: &str,
        thorough: bool,
        mut on_page: impl FnMut(Vec<Track>) -> bool,
    ) -> Result<(), ApiError> {
        for page in 0..if thorough { SEARCH_PAGES } else { 1 } {
            let offset = page * SEARCH_PAGE;
            let reply = self.call(
                &format!("{API}search"),
                &[("q", text), ("type", "track"), ("limit", &SEARCH_PAGE.to_string()), ("offset", &offset.to_string())],
                None,
            )?;
            let items = reply["tracks"]["items"].as_array().map(Vec::as_slice).unwrap_or_default();
            let tracks = items.iter().enumerate().filter_map(|(i, t)| parse_track(t, offset + i)).collect();
            if !on_page(tracks) || items.len() < SEARCH_PAGE {
                break;
            }
        }
        Ok(())
    }

    pub fn device_id(&self, name: &str) -> Result<Option<String>, ApiError> {
        let reply = self.call(&format!("{API}me/player/devices"), &[], None)?;
        Ok(reply["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["name"] == name)
            .and_then(|d| d["id"].as_str())
            .map(str::to_owned))
    }

    pub fn play(&self, device: &str, start: &Start) -> Result<(), ApiError> {
        self.call(&format!("{API}me/player/play"), &[("device_id", device)], Some(&play_body(start))).map(drop)
    }
}

/// Loads several pages at once but hands them over in order. Stops at the first
/// error or when `on_page` returns false.
fn in_order<T: Send, E: Send>(
    pages: std::ops::Range<usize>,
    load: impl Fn(usize) -> Result<T, E> + Sync,
    mut on_page: impl FnMut(T) -> bool,
) -> Result<(), E> {
    let upcoming = AtomicUsize::new(pages.start);
    let stopped = AtomicBool::new(false);
    let (sender, loaded) = mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..PARALLEL.min(pages.len()) {
            let (sender, load, upcoming, stopped, end) = (sender.clone(), &load, &upcoming, &stopped, pages.end);
            scope.spawn(move || {
                while !stopped.load(SeqCst) {
                    let page = upcoming.fetch_add(1, SeqCst);
                    if page >= end || sender.send((page, load(page))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let mut early = BTreeMap::new();
        let mut due = pages.start;
        for (page, result) in loaded {
            early.insert(page, result);
            while let Some(result) = early.remove(&due) {
                due += 1;
                let result = result.map(&mut on_page);
                if !matches!(result, Ok(true)) {
                    stopped.store(true, SeqCst);
                    return result.map(drop);
                }
            }
        }
        Ok(())
    })
}

fn play_body(start: &Start) -> Value {
    match start {
        Start::Context { uri, position: Some(position) } => {
            json!({"context_uri": uri, "offset": {"position": position}})
        }
        Start::Context { uri, position: None } => json!({"context_uri": uri}),
        Start::Tracks(uris) => json!({"uris": uris}),
    }
}

fn parse_playlists(page: &Value) -> Vec<Playlist> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    page["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| Playlist {
            id: text(&p["id"]),
            name: text(&p["name"]),
            uri: text(&p["uri"]),
            cover_url: pick_image(&p["images"], SMALL_COVER),
            large_cover_url: pick_image(&p["images"], LARGE_COVER),
        })
        // IDs go into a URL path, so only plain ones are accepted.
        .filter(|p| !p.id.is_empty() && p.id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .collect()
}

/// The smallest picture that is wide enough, else the widest one. Pictures that
/// users uploaded come without a width.
fn pick_image(images: &Value, width: u64) -> String {
    let mut known: Vec<_> = images
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| Some((i["width"].as_u64().unwrap_or(u64::MAX), i["url"].as_str()?)))
        .filter(|(_, url)| url.starts_with("https://"))
        .collect();
    known.sort_by_key(|(w, _)| *w);
    known.iter().find(|(w, _)| *w >= width).or(known.last()).map(|(_, url)| url.to_string()).unwrap_or_default()
}

fn parse_items(items: &[Value], start: usize) -> Vec<Track> {
    items
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| {
            // Playlists use "item"; liked songs use "track".
            let track = if entry["item"].is_object() { &entry["item"] } else { &entry["track"] };
            parse_track(track, start + i)
        })
        .collect()
}

fn parse_track(track: &Value, position: usize) -> Option<Track> {
    let uri = track["uri"].as_str().filter(|uri| uri.starts_with("spotify:track:"))?;
    let artists: Vec<_> =
        track["artists"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str()).collect();
    Some(Track {
        title: track["name"].as_str().unwrap_or_default().to_owned(),
        artist: artists.join(", "),
        uri: uri.to_owned(),
        duration_ms: track["duration_ms"].as_u64().unwrap_or(0),
        position,
        cover_url: pick_image(&track["album"]["images"], SMALL_COVER),
    })
}

/// Tests must not touch the sign-in of whoever runs them.
const CREDENTIAL: &str = if cfg!(test) { "Pebble test" } else { "Pebble" };

/// The refresh token works like a password, so Windows Credential Manager keeps it.
fn credential() -> Option<keyring::Entry> {
    keyring::Entry::new(CREDENTIAL, "spotify-refresh-token").ok()
}

fn stored_refresh() -> Option<String> {
    String::from_utf8(credential()?.get_secret().ok()?).ok().filter(|t| !t.is_empty())
}

fn store_refresh(token: &str) -> Result<(), String> {
    credential()
        .ok_or("Windows Credential Manager is not available")?
        .set_secret(token.as_bytes())
        .map_err(|e| format!("Could not save the sign-in: {e}"))
}

fn forget_refresh() -> Result<(), String> {
    match credential().ok_or("Windows Credential Manager is not available")?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(format!("Could not delete the sign-in: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str) -> Value {
        json!({"name": name, "uri": format!("spotify:track:{name}"), "duration_ms": 1000,
               "artists": [{"name": "A"}, {"name": "B"}]})
    }

    #[test]
    fn positions_count_entries_that_are_not_shown() {
        let items = [
            json!({"item": track("one")}),
            json!({"item": null}),
            json!({"item": {"name": "file", "uri": "spotify:local:x"}}),
            json!({"track": track("two")}),
        ];
        let tracks = parse_items(&items, 50);
        let found: Vec<_> = tracks.iter().map(|t| (t.title.as_str(), t.position)).collect();
        assert_eq!(found, [("one", 50), ("two", 53)]);
        assert_eq!(tracks[0].artist, "A, B");
    }

    #[test]
    fn pages_arrive_in_order() {
        let slow_first = |page: usize| {
            std::thread::sleep(Duration::from_millis(if page % 4 == 1 { 20 } else { 1 }));
            if page == 30 {
                Err("broken")
            } else {
                Ok(page)
            }
        };
        let mut seen = Vec::new();
        let result = in_order(1..20, slow_first, |page| {
            seen.push(page);
            true
        });
        assert_eq!(result, Ok(()));
        assert!(seen.iter().copied().eq(1..20));

        let mut count = 0;
        assert_eq!(
            in_order(1..99, slow_first, |_| {
                count += 1;
                true
            }),
            Err("broken")
        );
        assert_eq!(count, 29);
        count = 0;
        assert_eq!(
            in_order(1..99, slow_first, |_| {
                count += 1;
                count < 5
            }),
            Ok(())
        );
        assert_eq!(count, 5);
        assert_eq!(in_order(1..1, slow_first, |_| panic!("no pages")), Ok(()));
    }

    #[test]
    fn picks_the_smallest_sharp_picture() {
        let image = |width: Value, name: &str| json!({"width": width, "url": format!("https://i/{name}")});
        let album = json!([image(json!(640), "l"), image(json!(300), "m"), image(json!(64), "s")]);
        assert_eq!(pick_image(&album, 60), "https://i/s");
        assert_eq!(pick_image(&album, 200), "https://i/m");
        assert_eq!(pick_image(&album, 2000), "https://i/l");
        assert_eq!(pick_image(&json!([image(Value::Null, "own")]), 60), "https://i/own");
        assert_eq!(pick_image(&json!([{"width": 64, "url": "http://plain"}]), 60), "");
        assert_eq!(pick_image(&json!([]), 60), "");
        assert_eq!(pick_image(&Value::Null, 60), "");
    }

    #[test]
    fn drops_playlists_with_unusable_ids() {
        let page = json!({"items": [
            {"id": "abc123", "name": "Good", "uri": "spotify:playlist:abc123"},
            {"id": "../me", "name": "Bad", "uri": "x"}, null
        ]});
        let names: Vec<_> = parse_playlists(&page).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Good"]);
    }

    #[test]
    fn never_sends_the_token_to_other_servers() {
        let api = Api::new(std::env::temp_dir().join("pebble-no-such-folder"));
        for url in ["https://example.com/v1/", "http://api.spotify.com/v1/", "https://api.spotify.com.evil.test/v1/"] {
            assert!(matches!(api.call(url, &[], None), Err(ApiError::Other(m)) if m.contains("unexpected")));
        }
    }

    #[test]
    fn builds_play_requests() {
        let context = play_body(&Start::Context { uri: "spotify:playlist:x".into(), position: Some(7) });
        assert_eq!(context, json!({"context_uri": "spotify:playlist:x", "offset": {"position": 7}}));
        let unlisted = play_body(&Start::Context { uri: "spotify:playlist:x".into(), position: None });
        assert_eq!(unlisted, json!({"context_uri": "spotify:playlist:x"}));
        assert_eq!(play_body(&Start::Tracks(vec!["u".into()])), json!({"uris": ["u"]}));
    }

    #[test]
    fn signing_out_leaves_nothing_behind() {
        let api = Api::new(std::env::temp_dir().join("pebble-no-such-folder"));
        store_refresh("made up").unwrap();
        assert_eq!(stored_refresh().as_deref(), Some("made up"));
        assert_eq!(api.sign_out(), Ok(()));
        assert_eq!(stored_refresh(), None);
        assert_eq!(api.sign_out(), Ok(()), "signing out twice is fine");
        assert!(matches!(api.access_token(None), Err(ApiError::SignedOut)));
    }
}
