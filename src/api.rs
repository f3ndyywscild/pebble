//! The few Spotify Web API calls Pebble needs.

use crate::auth::{self, AuthError, Tokens};
use crate::remote::Device;
use crate::soloist::{now_ms, Command, Repeat, State};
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
pub const SEARCH_PAGE: usize = 10;
const SEARCH_PAGES: usize = 3;
const LIST_PAGE: usize = 50;
/// Artists and albums shown above the songs that were found.
const SEARCH_EXTRAS: usize = 2;
/// Spotify lists ten releases of an artist per request; the newest come first.
const RELEASE_PAGE: usize = 10;
const RELEASE_PAGES: usize = 5;
/// Pages of a long list that are asked for at the same time.
const PARALLEL: usize = 4;
/// Smallest widths that still look sharp in a list and above a list.
const SMALL_COVER: u64 = 60;
const LARGE_COVER: u64 = 200;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Artist {
    /// Empty if Spotify did not say.
    pub id: String,
    pub name: String,
}

impl Artist {
    pub fn new(uri: &str, name: &str) -> Self {
        let id = uri.strip_prefix("spotify:artist:").filter(|id| plain(id)).unwrap_or_default();
        // Tabs and line breaks separate packed artists.
        Artist { id: id.to_owned(), name: name.replace(['\t', '\n'], " ") }
    }
}

/// Puts artists into one text, which takes far less memory in long lists.
pub fn pack(artists: &[Artist]) -> String {
    artists.iter().map(|a| format!("{}\t{}", a.id, a.name)).collect::<Vec<_>>().join("\n")
}

pub fn unpack(packed: &str) -> Vec<Artist> {
    let artist = |(id, name): (&str, &str)| Artist { id: id.to_owned(), name: name.to_owned() };
    packed.split('\n').filter_map(|line| line.split_once('\t')).map(artist).collect()
}

pub fn names(artists: &[Artist]) -> String {
    artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
}

/// IDs go into a URL path, so only plain ones are accepted.
fn plain(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn checked(id: &str) -> Result<&str, ApiError> {
    if plain(id) {
        Ok(id)
    } else {
        Err(ApiError::NotFound)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub cover_url: String,
    /// The kind of album, and who made it or when.
    pub details: String,
}

/// One row of a list.
pub enum Item {
    Song(Track),
    Album(Album),
    Artist(Artist, String),
    Heading(&'static str),
}

/// What is written above the songs of an album or artist.
#[derive(Default)]
pub struct Header {
    pub title: String,
    pub cover_url: String,
    pub artists: Vec<Artist>,
    pub year: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub artists: Vec<Artist>,
    pub album: String,
    pub album_id: String,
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
    /// The user may add songs to it.
    pub editable: bool,
}

pub enum Start {
    /// Without a position the playlist starts wherever Spotify likes.
    Context {
        uri: String,
        position: Option<usize>,
    },
    Tracks(Vec<String>),
}

#[derive(Clone, Copy, PartialEq)]
enum Method {
    Get,
    Put,
    Post,
    Delete,
}

#[derive(Debug)]
pub enum ApiError {
    SignedOut,
    NotFound,
    Forbidden(String),
    /// The user signed in before Pebble asked for this permission.
    NotPermitted,
    /// Spotify only lists the songs of the user's own playlists.
    NotListed,
    Other(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            ApiError::SignedOut => f.write_str("Please sign in to Spotify again."),
            ApiError::NotPermitted => {
                f.write_str("Spotify needs your permission first. Sign in once more, then add the song again.")
            }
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
        self.send(if body.is_some() { Method::Put } else { Method::Get }, url, query, body)
    }

    fn send(&self, method: Method, url: &str, query: &[(&str, &str)], body: Option<&Value>) -> Result<Value, ApiError> {
        // The token must never go to another server, whatever a reply links to.
        if !url.starts_with(API) {
            return Err(ApiError::Other("Spotify sent an unexpected link".into()));
        }
        let mut rejected: Option<String> = None;
        let mut waits = 0;
        loop {
            let token = self.access_token(rejected.as_deref())?;
            let bearer = format!("Bearer {token}");
            let query = query.iter().copied();
            let result = match method {
                Method::Get => self.agent.get(url).query_pairs(query).header("Authorization", &bearer).call(),
                Method::Delete => self.agent.delete(url).query_pairs(query).header("Authorization", &bearer).call(),
                Method::Put | Method::Post => {
                    let request = if method == Method::Put { self.agent.put(url) } else { self.agent.post(url) };
                    request
                        .query_pairs(query)
                        .header("Authorization", &bearer)
                        .header("Content-Type", "application/json")
                        .send(body.map(Value::to_string).unwrap_or_default())
                }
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
                    return Err(match status {
                        403 if reason.to_lowercase().contains("scope") => ApiError::NotPermitted,
                        403 => ApiError::Forbidden(message),
                        _ => ApiError::Other(message),
                    });
                }
            }
        }
    }

    pub fn playlists(&self) -> Result<Vec<Playlist>, ApiError> {
        // Without an answer only shared playlists can be added to.
        let me = self.call(&format!("{API}me"), &[], None).unwrap_or_default();
        let me = me["id"].as_str().unwrap_or_default();
        let mut all = Vec::new();
        let mut page = self.call(&format!("{API}me/playlists"), &[("limit", "50")], None)?;
        loop {
            all.extend(parse_playlists(&page, me));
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
        mut on_page: impl FnMut(Vec<Item>) -> bool,
    ) -> Result<(), ApiError> {
        for page in 0..if thorough { SEARCH_PAGES } else { 1 } {
            let offset = page * SEARCH_PAGE;
            let kinds = if page == 0 { "track,artist,album" } else { "track" };
            let reply = self.call(
                &format!("{API}search"),
                &[("q", text), ("type", kinds), ("limit", &SEARCH_PAGE.to_string()), ("offset", &offset.to_string())],
                None,
            )?;
            let items = reply["tracks"]["items"].as_array().map(Vec::as_slice).unwrap_or_default();
            let mut rows: Vec<_> =
                list(&reply["artists"]["items"]).filter_map(parse_artist).take(SEARCH_EXTRAS).collect();
            let albums = list(&reply["albums"]["items"]).filter_map(|a| parse_album(a, true));
            rows.extend(albums.take(SEARCH_EXTRAS).map(Item::Album));
            rows.extend(items.iter().enumerate().filter_map(|(i, t)| parse_track(t, offset + i)).map(Item::Song));
            if !on_page(rows) || items.len() < SEARCH_PAGE {
                break;
            }
        }
        Ok(())
    }

    /// Loads an album. The header comes with the first songs.
    pub fn album(&self, id: &str, mut on_page: impl FnMut(Option<Header>, Vec<Item>) -> bool) -> Result<(), ApiError> {
        let id = checked(id)?;
        let album = self.call(&format!("{API}albums/{id}"), &[], None)?;
        let cover = pick_image(&album["images"], SMALL_COVER);
        // The songs of an album come without it.
        let parse = |page: &Value, start: usize| -> Vec<Item> {
            let songs = list(&page["items"]).enumerate().filter_map(|(i, t)| parse_track(t, start + i));
            songs.map(|t| Item::Song(Track { cover_url: cover.clone(), ..t })).collect()
        };
        let header = Header {
            title: text(&album["name"]),
            cover_url: pick_image(&album["images"], LARGE_COVER),
            artists: parse_artists(&album),
            year: year(&album),
        };
        let mut wanted = on_page(Some(header), parse(&album["tracks"], 0));
        let total = album["tracks"]["total"].as_u64().unwrap_or(0) as usize;
        let mut seen = list(&album["tracks"]["items"]).count();
        while wanted && seen > 0 && seen < total {
            let query = [("limit", &*LIST_PAGE.to_string()), ("offset", &*seen.to_string())];
            let page = self.call(&format!("{API}albums/{id}/tracks"), &query, None)?;
            let count = list(&page["items"]).count();
            if count == 0 {
                break;
            }
            wanted = on_page(None, parse(&page, seen));
            seen += count;
        }
        Ok(())
    }

    /// Loads an artist: the best known songs, then albums, then singles.
    pub fn artist(&self, id: &str, mut on_page: impl FnMut(Option<Header>, Vec<Item>) -> bool) -> Result<(), ApiError> {
        let id = checked(id)?;
        let artist = self.call(&format!("{API}artists/{id}"), &[], None)?;
        let name = text(&artist["name"]);
        let cover_url = pick_image(&artist["images"], LARGE_COVER);
        if !on_page(Some(Header { title: name.clone(), cover_url, ..Header::default() }), Vec::new()) {
            return Ok(());
        }
        let songs = self.popular(id, &name)?;
        if !songs.is_empty() {
            let rows = std::iter::once(Item::Heading("Popular songs")).chain(songs.into_iter().map(Item::Song));
            if !on_page(None, rows.collect()) {
                return Ok(());
            }
        }
        for (group, heading) in [("album", "Albums"), ("single", "Singles and EPs")] {
            for page in 0..RELEASE_PAGES {
                let reply = self.call(
                    &format!("{API}artists/{id}/albums"),
                    &[
                        ("include_groups", group),
                        ("limit", &RELEASE_PAGE.to_string()),
                        ("offset", &(page * RELEASE_PAGE).to_string()),
                    ],
                    None,
                )?;
                let count = list(&reply["items"]).count();
                let mut rows: Vec<_> =
                    list(&reply["items"]).filter_map(|a| parse_album(a, false)).map(Item::Album).collect();
                if page == 0 && !rows.is_empty() {
                    rows.insert(0, Item::Heading(heading));
                }
                if !on_page(None, rows) {
                    return Ok(());
                }
                if count < RELEASE_PAGE {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Spotify does not give every app its own list of an artist's popular
    /// songs. A search finds much the same.
    fn popular(&self, id: &str, name: &str) -> Result<Vec<Track>, ApiError> {
        match self.call(&format!("{API}artists/{id}/top-tracks"), &[], None) {
            Ok(reply) => return Ok(list(&reply["tracks"]).filter_map(|t| parse_track(t, 0)).collect()),
            Err(ApiError::Forbidden(_) | ApiError::NotFound) => {}
            Err(e) => return Err(e),
        }
        let query = format!("artist:\"{}\"", name.replace('"', " "));
        let limit = SEARCH_PAGE.to_string();
        let reply = self.call(&format!("{API}search"), &[("q", &query), ("type", "track"), ("limit", &limit)], None)?;
        let songs = list(&reply["tracks"]["items"]).filter_map(|t| parse_track(t, 0));
        // Others may have the same name.
        Ok(songs.filter(|t| t.artists.iter().any(|a| a.id == id)).collect())
    }

    /// Looks up a song, for its album and artists.
    pub fn track(&self, uri: &str) -> Result<Track, ApiError> {
        let id = uri.strip_prefix("spotify:track:").filter(|id| plain(id)).ok_or(ApiError::NotFound)?;
        parse_track(&self.call(&format!("{API}tracks/{id}"), &[], None)?, 0).ok_or(ApiError::NotFound)
    }

    pub fn is_liked(&self, uri: &str) -> Result<bool, ApiError> {
        Ok(self.call(&format!("{API}me/library/contains"), &[("uris", uri)], None)?[0] == true)
    }

    pub fn like(&self, uri: &str, like: bool) -> Result<(), ApiError> {
        let method = if like { Method::Put } else { Method::Delete };
        self.send(method, &format!("{API}me/library"), &[("uris", uri)], None).map(drop)
    }

    /// Adds a song to the end of a playlist.
    pub fn add_to_playlist(&self, playlist: &str, uri: &str) -> Result<(), ApiError> {
        let url = format!("{API}playlists/{}/items", checked(playlist)?);
        self.send(Method::Post, &url, &[], Some(&json!({"uris": [uri]}))).map(drop)
    }

    /// The devices Spotify can play on right now.
    pub fn devices(&self) -> Result<Vec<Device>, ApiError> {
        let reply = self.call(&format!("{API}me/player/devices"), &[], None)?;
        Ok(reply["devices"].as_array().into_iter().flatten().filter_map(parse_device).collect())
    }

    pub fn device_id(&self, name: &str) -> Result<Option<String>, ApiError> {
        Ok(self.devices()?.into_iter().find(|d| d.name == name).map(|d| d.id))
    }

    /// Moves the music to another device. What was paused stays paused.
    pub fn transfer(&self, device: &str, play: bool) -> Result<(), ApiError> {
        let body = json!({"device_ids": [device], "play": play});
        self.call(&format!("{API}me/player"), &[], Some(&body)).map(drop)
    }

    /// What plays, and on which device. `None` if nothing does.
    pub fn player(&self) -> Result<Option<(Device, State)>, ApiError> {
        Ok(parse_player(&self.call(&format!("{API}me/player"), &[], None)?))
    }

    pub fn control(&self, command: Command, device: &str) -> Result<(), ApiError> {
        let (method, path, value) = match command {
            Command::Activate => return Ok(()),
            Command::Play => (Method::Put, "play", None),
            Command::Pause => (Method::Put, "pause", None),
            Command::Next => (Method::Post, "next", None),
            Command::Previous => (Method::Post, "previous", None),
            Command::Seek(ms) => (Method::Put, "seek", Some(("position_ms", ms.to_string()))),
            Command::Volume(volume) => (Method::Put, "volume", Some(("volume_percent", volume.to_string()))),
            Command::Shuffle(on) => (Method::Put, "shuffle", Some(("state", on.to_string()))),
            Command::Repeat(repeat) => {
                let name = match repeat {
                    Repeat::Off => "off",
                    Repeat::Context => "context",
                    Repeat::Track => "track",
                };
                (Method::Put, "repeat", Some(("state", name.to_owned())))
            }
        };
        let mut query = vec![("device_id", device)];
        query.extend(value.as_ref().map(|(name, value)| (*name, value.as_str())));
        self.send(method, &format!("{API}me/player/{path}"), &query, None).map(drop)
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

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn year(album: &Value) -> String {
    album["release_date"].as_str().unwrap_or_default().chars().take(4).collect()
}

fn parse_artists(of: &Value) -> Vec<Artist> {
    let artist = |a: &Value| Some(Artist::new(a["uri"].as_str().unwrap_or_default(), a["name"].as_str()?));
    list(&of["artists"]).filter_map(artist).collect()
}

fn parse_artist(artist: &Value) -> Option<Item> {
    let found = Artist::new(artist["uri"].as_str()?, artist["name"].as_str()?);
    (!found.id.is_empty()).then(|| Item::Artist(found, pick_image(&artist["images"], SMALL_COVER)))
}

fn parse_album(album: &Value, by: bool) -> Option<Album> {
    let id = album["id"].as_str().filter(|id| plain(id))?;
    let kind = match album["album_type"].as_str() {
        Some("single") => "Single",
        Some("compilation") => "Compilation",
        _ => "Album",
    };
    let more = if by { names(&parse_artists(album)) } else { year(album) };
    Some(Album {
        id: id.to_owned(),
        name: text(&album["name"]),
        cover_url: pick_image(&album["images"], SMALL_COVER),
        details: if more.is_empty() { kind.to_owned() } else { format!("{kind} \u{b7} {more}") },
    })
}

fn parse_playlists(page: &Value, me: &str) -> Vec<Playlist> {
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
            editable: p["collaborative"] == true || (!me.is_empty() && p["owner"]["id"] == me),
        })
        .filter(|p| plain(&p.id))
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

/// Leaves out devices that Spotify does not let others control.
fn parse_device(device: &Value) -> Option<Device> {
    if device["is_restricted"] == true {
        return None;
    }
    let id = device["id"].as_str().filter(|id| !id.is_empty())?;
    Some(Device { id: id.to_owned(), name: device["name"].as_str().unwrap_or_default().to_owned() })
}

fn parse_player(player: &Value) -> Option<(Device, State)> {
    let device = parse_device(&player["device"])?;
    let item = &player["item"];
    let playing = player["is_playing"] == true;
    let mut state = State {
        connected: true,
        logged_in: true,
        active: true,
        // Podcasts and adverts have no more than this.
        title: item["name"].as_str().unwrap_or_default().to_owned(),
        duration_ms: item["duration_ms"].as_u64().unwrap_or(0),
        playing,
        position_ms: player["progress_ms"].as_u64().unwrap_or(0),
        position_at_ms: now_ms(),
        speed: if playing { 1.0 } else { 0.0 },
        volume: player["device"]["volume_percent"].as_u64().unwrap_or(100).min(100) as u8,
        shuffle: player["shuffle_state"] == true,
        repeat: match player["repeat_state"].as_str() {
            Some("context") => Repeat::Context,
            Some("track") => Repeat::Track,
            _ => Repeat::Off,
        },
        ..State::default()
    };
    if let Some(track) = parse_track(item, 0) {
        state.uri = track.uri;
        state.people = pack(&track.artists);
        state.artist = track.artist;
        state.cover_url = track.cover_url;
    }
    Some((device, state))
}

fn parse_track(track: &Value, position: usize) -> Option<Track> {
    let uri = track["uri"].as_str().filter(|uri| uri.starts_with("spotify:track:"))?;
    let artists = parse_artists(track);
    Some(Track {
        title: track["name"].as_str().unwrap_or_default().to_owned(),
        artist: names(&artists),
        artists,
        album: text(&track["album"]["name"]),
        album_id: track["album"]["id"].as_str().filter(|id| plain(id)).unwrap_or_default().to_owned(),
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
    fn reads_what_another_device_plays() {
        let mut reply = json!({
            "device": {"id": "tv", "name": "TV", "is_restricted": false, "volume_percent": 30},
            "item": {"uri": "spotify:track:1", "name": "Song", "duration_ms": 9000, "artists": [{"name": "A"}],
                "album": {"images": []}},
            "is_playing": true, "progress_ms": 4000, "shuffle_state": true, "repeat_state": "context"
        });
        let (device, state) = parse_player(&reply).unwrap();
        assert_eq!((device.id.as_str(), device.name.as_str()), ("tv", "TV"));
        assert!(state.playing && state.shuffle && state.repeat == Repeat::Context);
        assert_eq!((state.title.as_str(), state.artist.as_str(), state.volume), ("Song", "A", 30));
        reply["item"] = Value::Null;
        assert_eq!(parse_player(&reply).unwrap().1.title, "");
        reply["device"]["is_restricted"] = json!(true);
        assert!(parse_player(&reply).is_none() && parse_player(&Value::Null).is_none());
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
            {"id": "abc123", "name": "Good", "uri": "spotify:playlist:abc123", "owner": {"id": "me"}},
            {"id": "def", "name": "Shared", "uri": "x", "owner": {"id": "you"}, "collaborative": true},
            {"id": "ghi", "name": "Theirs", "uri": "x", "owner": {"id": "you"}},
            {"id": "../me", "name": "Bad", "uri": "x"}, null
        ]});
        let editable = |me| parse_playlists(&page, me).into_iter().map(|p| (p.name, p.editable)).collect::<Vec<_>>();
        let expected = |mine| [("Good".into(), mine), ("Shared".into(), true), ("Theirs".into(), false)];
        assert_eq!(editable("me"), expected(true));
        assert_eq!(editable(""), expected(false));
    }

    #[test]
    fn packs_artists_with_commas_in_their_names() {
        let artists =
            [Artist::new("spotify:artist:a1", "Tyler, The Creator"), Artist::new("spotify:artist:../me", "B\tC")];
        assert_eq!((artists[1].id.as_str(), artists[1].name.as_str()), ("", "B C"));
        assert_eq!(unpack(&pack(&artists)), artists);
        assert_eq!(names(&artists), "Tyler, The Creator, B C");
        assert!(unpack("").is_empty());
    }

    #[test]
    fn reads_albums() {
        let mut album = json!({"id": "a1", "name": "N", "album_type": "single", "release_date": "1998-03-10",
            "artists": [{"name": "A", "uri": "spotify:artist:x"}]});
        assert_eq!(parse_album(&album, false).unwrap().details, "Single \u{b7} 1998");
        assert_eq!(parse_album(&album, true).unwrap().details, "Single \u{b7} A");
        album["id"] = json!("../me");
        assert_eq!(parse_album(&album, true), None);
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
