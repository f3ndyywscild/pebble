//! Lists that were loaded before, saved on disk. Spotify only answers a limited
//! number of requests, so Pebble asks again only for what may have changed.
//!
//! A file has one line of JSON about the list and one for every row, so that
//! only one row at a time is in memory twice.

use crate::api::{names, pack, plain, unpack, Album, Artist, Header, Item, Playlist, Track};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Changes when older versions can no longer be read.
const FORMAT: u64 = 1;
/// Lists that nobody opened for this long are deleted.
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

/// A list, or as much of it as Spotify let Pebble load.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    pub header: Header,
    /// How many entries it has, and how many of them were loaded. Both count
    /// entries that Pebble cannot show.
    pub total: usize,
    pub seen: usize,
    /// Spotify's mark for this state of a playlist.
    pub version: String,
    pub rows: Vec<Item>,
}

impl Saved {
    pub fn complete(&self) -> bool {
        self.seen >= self.total
    }

    /// Takes out every entry of this song. False if there is none.
    pub fn remove(&mut self, uri: &str) -> bool {
        let mut gone = 0;
        self.rows.retain_mut(|row| {
            let Item::Song(track) = row else { return true };
            if track.uri == uri {
                gone += 1;
                return false;
            }
            track.position -= gone;
            true
        });
        self.total -= gone;
        self.seen -= gone;
        gone > 0
    }
}

pub struct Store {
    folder: PathBuf,
    /// Counts how often everything was forgotten, so that work which started
    /// before that does not bring it back.
    age: Mutex<u64>,
}

impl Store {
    pub fn new(folder: PathBuf) -> Self {
        let store = Store { folder, age: Mutex::default() };
        store.clean();
        store
    }

    pub fn age(&self) -> u64 {
        *self.age.lock().unwrap()
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.txt"))
    }

    pub fn read(&self, name: &str) -> Option<Saved> {
        let mut lines = BufReader::new(File::open(self.file(name)).ok()?).lines();
        let mut next = || serde_json::from_str::<Value>(&lines.next()?.ok()?).ok();
        let about = next()?;
        if about["format"] != FORMAT {
            return None;
        }
        let number = |value: &Value| value.as_u64().map(|n| n as usize);
        let header = Header {
            title: text(&about["title"]),
            cover_url: text(&about["cover"]),
            artists: unpack(about["artists"].as_str()?),
            year: text(&about["year"]),
        };
        let count = number(&about["rows"])?;
        let rows: Vec<_> = std::iter::from_fn(|| next().as_ref().and_then(to_row)).take(count).collect();
        // Something damaged the file.
        if rows.len() != count {
            return None;
        }
        Some(Saved {
            header,
            total: number(&about["total"])?,
            seen: number(&about["seen"])?,
            version: text(&about["version"]),
            rows,
        })
    }

    /// Losing a list only costs a few requests, so nobody hears of failures.
    pub fn write(&self, name: &str, age: u64, list: &Saved) {
        let current = self.age.lock().unwrap();
        if *current != age {
            return;
        }
        let new = self.folder.join(format!("{name}.new"));
        let write = || {
            fs::create_dir_all(&self.folder)?;
            let mut file = BufWriter::new(File::create(&new)?);
            let about = json!({
                "format": FORMAT, "title": list.header.title, "cover": list.header.cover_url, "year": list.header.year,
                "artists": pack(&list.header.artists), "total": list.total, "seen": list.seen, "version": list.version,
                "rows": list.rows.len(),
            });
            writeln!(file, "{about}")?;
            for row in &list.rows {
                writeln!(file, "{}", from_row(row))?;
            }
            file.into_inner()?.sync_all()?;
            fs::rename(&new, self.file(name))
        };
        if write().is_err() {
            let _ = fs::remove_file(&new);
        }
    }

    /// How long ago the list was compared with Spotify's.
    pub fn checked(&self, name: &str) -> Option<Duration> {
        SystemTime::now().duration_since(fs::metadata(self.file(name)).ok()?.modified().ok()?).ok()
    }

    /// Notes that the list is as Spotify has it.
    pub fn touch(&self, name: &str) {
        self.date(name, SystemTime::now());
    }

    /// Notes that Spotify has to be asked before the list is trusted again.
    pub fn doubt(&self, name: &str) {
        self.date(name, SystemTime::now() - Duration::from_secs(24 * 3600));
    }

    fn date(&self, name: &str, time: SystemTime) {
        if let Ok(file) = File::options().write(true).open(self.file(name)) {
            let _ = file.set_modified(time);
        }
    }

    /// Whose lists these are.
    pub fn owner(&self) -> Option<String> {
        fs::read_to_string(self.folder.join("owner")).ok().filter(|id| !id.is_empty())
    }

    pub fn set_owner(&self, age: u64, id: &str) {
        let current = self.age.lock().unwrap();
        if *current == age && fs::create_dir_all(&self.folder).is_ok() {
            let _ = fs::write(self.folder.join("owner"), id);
        }
    }

    pub fn forget(&self) -> Result<(), String> {
        let mut age = self.age.lock().unwrap();
        *age += 1;
        match fs::remove_dir_all(&self.folder) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Could not delete the saved lists: {e}")),
            _ => Ok(()),
        }
    }

    fn clean(&self) {
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let old =
                entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > KEEP));
            if old && entry.file_name() != "owner" {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn from_row(row: &Item) -> Value {
    match row {
        Item::Song(t) => {
            json!([
                "song",
                t.title,
                pack(&t.artists),
                t.album,
                t.album_id,
                t.uri,
                t.duration_ms,
                t.position,
                t.cover_url
            ])
        }
        Item::Album(a) => json!(["album", a.id, a.name, a.cover_url, a.details]),
        Item::Artist(a, cover_url) => json!(["artist", a.id, a.name, cover_url]),
        Item::Heading(title) => json!(["heading", title]),
        Item::Playlist(p) => json!(["playlist", p.id, p.name, p.uri, p.cover_url, p.large_cover_url, p.editable]),
    }
}

fn to_row(row: &Value) -> Option<Item> {
    let at = |i: usize| text(&row[i]);
    // IDs go into a URL path, so only plain ones are accepted.
    let id = |i: usize| Some(at(i)).filter(|id| plain(id));
    Some(match row[0].as_str()? {
        "song" => Item::Song(Track {
            title: at(1),
            artist: names(&unpack(row[2].as_str()?)),
            artists: unpack(row[2].as_str()?),
            album: at(3),
            album_id: at(4),
            uri: at(5),
            duration_ms: row[6].as_u64()?,
            position: row[7].as_u64()? as usize,
            cover_url: at(8),
        }),
        "album" => Item::Album(Album { id: id(1)?, name: at(2), cover_url: at(3), details: at(4) }),
        "artist" => Item::Artist(Artist { id: id(1)?, name: at(2) }, at(3)),
        "heading" => Item::Heading(at(1)),
        "playlist" => Item::Playlist(Playlist {
            id: id(1)?,
            name: at(2),
            uri: at(3),
            cover_url: at(4),
            large_cover_url: at(5),
            editable: row[6].as_bool()?,
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> Store {
        let folder = std::env::temp_dir().join(format!("pebble-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        Store::new(folder)
    }

    fn list() -> Saved {
        let artist = Artist { id: "a1".into(), name: "Tyler, The \"Creator\"".into() };
        let song = Track {
            title: "Line\nbreak \u{442}".into(),
            artist: "Tyler, The \"Creator\", B".into(),
            artists: vec![artist.clone(), Artist { id: String::new(), name: "B".into() }],
            album: "Album".into(),
            album_id: "al1".into(),
            uri: "spotify:track:1".into(),
            duration_ms: 1234,
            position: 7,
            cover_url: "https://i/1".into(),
        };
        let album = Album { id: "al1".into(), name: "N".into(), cover_url: "c".into(), details: "Album".into() };
        let playlist = Playlist {
            id: "p1".into(),
            name: "P".into(),
            uri: "spotify:playlist:p1".into(),
            cover_url: String::new(),
            large_cover_url: "l".into(),
            editable: true,
        };
        Saved {
            header: Header {
                title: "T".into(),
                cover_url: "h".into(),
                artists: vec![artist.clone()],
                year: "1998".into(),
            },
            total: 9,
            seen: 8,
            version: "v".into(),
            rows: vec![
                Item::Heading("Songs".into()),
                Item::Song(song),
                Item::Album(album),
                Item::Artist(artist, "x".into()),
                Item::Playlist(playlist),
            ],
        }
    }

    #[test]
    fn reads_what_it_wrote() {
        let store = store("same");
        assert_eq!(store.read("liked"), None);
        store.write("liked", store.age(), &list());
        assert_eq!(store.read("liked"), Some(list()));
        assert!(store.checked("liked").unwrap() < Duration::from_secs(60));
        store.doubt("liked");
        assert!(store.checked("liked").unwrap() > Duration::from_secs(3600));
        store.touch("liked");
        assert!(store.checked("liked").unwrap() < Duration::from_secs(60));
        // A damaged file counts as none.
        let whole = fs::read_to_string(store.file("liked")).unwrap();
        fs::write(store.file("liked"), &whole[..whole.len() - 9]).unwrap();
        assert_eq!(store.read("liked"), None);
        store.forget().unwrap();
    }

    #[test]
    fn forgets_everything_for_good() {
        let store = store("gone");
        let age = store.age();
        store.set_owner(age, "me");
        store.write("liked", age, &list());
        assert_eq!(store.owner().as_deref(), Some("me"));
        store.forget().unwrap();
        // Something that was still loading ends only now.
        store.write("liked", age, &list());
        store.set_owner(age, "me");
        assert!(store.read("liked").is_none() && store.owner().is_none() && !store.folder.exists());
        assert_eq!(store.forget(), Ok(()), "nothing to forget is fine");
    }
}
