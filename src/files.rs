//! Music files in a folder of the user: finding them and reading their tags.

use crate::api::Track;
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::os::windows::fs::MetadataExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MB_ERR_INVALID_CHARS};

/// Marks the addresses of files, so they are never taken for songs on Spotify.
pub const SCHEME: &str = "file:";
const TYPES: [&str; 5] = ["mp3", "flac", "m4a", "ogg", "wav"];
const FOLDER_COVERS: [&str; 3] = ["cover.jpg", "folder.jpg", "cover.png"];
const BATCH: usize = 50;
/// Lyrics are far smaller; anything else is not worth reading.
const MAX_LYRICS: u64 = 1 << 20;
/// Reading such a file would download it, for example from OneDrive.
const ONLY_ONLINE: u32 = 0x0040_0000 | 0x0004_0000 | 0x0000_1000;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub track: Track,
    /// Tells whether the file changed since its tags were read.
    changed: Option<SystemTime>,
    size: u64,
}

pub fn path_of(uri: &str) -> Option<&Path> {
    uri.strip_prefix(SCHEME).map(Path::new)
}

/// Finds the music in a folder and the folders in it, in order of their names.
/// Hands it over in batches until `found` returns false. Files in `known` that
/// did not change are not read again.
pub fn scan(folder: &Path, known: Vec<Entry>, mut found: impl FnMut(Vec<Entry>) -> bool) -> Result<(), String> {
    fs::read_dir(folder).map_err(|e| format!("Could not open the folder: {e}"))?;
    let mut known: HashMap<String, Entry> = known.into_iter().map(|e| (e.track.uri.clone(), e)).collect();
    let mut folders = vec![folder.to_owned()];
    let mut batch = Vec::new();
    let mut count = 0;
    while let Some(folder) = folders.pop() {
        let (inner, files) = list(&folder);
        // The last one is taken first.
        folders.extend(inner.into_iter().rev());
        for (path, metadata) in files {
            let Some(uri) = path.to_str().map(|path| format!("{SCHEME}{path}")) else { continue };
            let (changed, size) = (metadata.modified().ok(), metadata.len());
            let mut entry = known
                .remove(&uri)
                .filter(|old| old.changed == changed && old.size == size)
                .unwrap_or_else(|| Entry { track: read_track(&path, &metadata, uri), changed, size });
            entry.track.position = count;
            count += 1;
            batch.push(entry);
            if batch.len() == BATCH && !found(std::mem::take(&mut batch)) {
                return Ok(());
            }
        }
    }
    if !batch.is_empty() {
        found(batch);
    }
    Ok(())
}

/// The folders and the music files in a folder. Links are not followed, so this
/// never runs in circles. What cannot be read is left out.
fn list(folder: &Path) -> (Vec<PathBuf>, Vec<(PathBuf, Metadata)>) {
    let mut entries: Vec<_> = fs::read_dir(folder).into_iter().flatten().flatten().collect();
    entries.sort_by_cached_key(|e| e.file_name().to_string_lossy().to_lowercase());
    let (mut folders, mut files) = (Vec::new(), Vec::new());
    for entry in entries {
        let (path, Ok(metadata)) = (entry.path(), entry.metadata()) else { continue };
        if metadata.is_dir() {
            folders.push(path);
        } else if metadata.is_file() && is_music(&path) {
            files.push((path, metadata));
        }
    }
    (folders, files)
}

fn is_music(path: &Path) -> bool {
    path.extension().is_some_and(|e| TYPES.iter().any(|t| e.eq_ignore_ascii_case(t)))
}

fn is_here(metadata: &Metadata) -> bool {
    metadata.file_attributes() & ONLY_ONLINE == 0
}

/// Damaged files can make the libraries that read them panic.
pub fn careful<T>(read: impl FnOnce() -> Option<T>) -> Option<T> {
    catch_unwind(AssertUnwindSafe(read)).ok().flatten()
}

fn read_tags(path: &Path, covers: bool) -> Option<TaggedFile> {
    careful(|| Probe::open(path).ok()?.options(ParseOptions::new().read_cover_art(covers)).read().ok())
}

/// A file without readable tags goes by its name.
fn read_track(path: &Path, metadata: &Metadata, uri: String) -> Track {
    let tagged = if is_here(metadata) { read_tags(path, false) } else { None };
    let tag = tagged.as_ref().and_then(|t| t.primary_tag().or_else(|| t.first_tag()));
    let clean = |text: Option<std::borrow::Cow<str>>| text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    Track {
        title: clean(tag.and_then(|t| t.title()))
            .unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned()),
        artist: clean(tag.and_then(|t| t.artist())).unwrap_or_default(),
        duration_ms: tagged.as_ref().map_or(0, |t| t.properties().duration().as_millis() as u64),
        position: 0,
        cover_url: uri.clone(),
        uri,
        ..Track::default()
    }
}

/// The picture inside a file, or else the one its folder has.
pub fn cover(path: &Path) -> Option<Vec<u8>> {
    if !is_here(&fs::metadata(path).ok()?) {
        return None;
    }
    let inside = read_tags(path, true).and_then(|tagged| {
        let pictures: Vec<_> = tagged.tags().iter().flat_map(|t| t.pictures()).collect();
        let front = pictures.iter().find(|p| p.pic_type() == PictureType::CoverFront);
        front.or(pictures.first()).map(|p| p.data().to_vec())
    });
    inside.or_else(|| {
        let folder = path.parent()?;
        let picture = FOLDER_COVERS.iter().map(|name| folder.join(name));
        picture.into_iter().find(|p| fs::metadata(p).is_ok_and(|m| is_here(&m))).and_then(|p| fs::read(p).ok())
    })
}

/// The texts with the words of a song: one in a file beside it, and those in its tags.
pub fn lyrics(path: &Path) -> Vec<String> {
    let beside = path.with_extension("lrc");
    let small = |m: Metadata| m.is_file() && is_here(&m) && m.len() <= MAX_LYRICS;
    let beside = fs::metadata(&beside).is_ok_and(small).then(|| fs::read(&beside).ok()).flatten();
    let mut texts: Vec<_> = beside.and_then(decode).into_iter().collect();
    if fs::metadata(path).is_ok_and(|m| is_here(&m)) {
        let tagged = read_tags(path, false);
        for tag in tagged.iter().flat_map(|t| t.tags()) {
            for key in [ItemKey::Lyrics, ItemKey::UnsyncLyrics] {
                let small = tag.get_strings(key).filter(|t| t.len() as u64 <= MAX_LYRICS);
                texts.extend(small.map(str::to_owned));
            }
        }
    }
    texts
}

/// Reads UTF-8, UTF-16 if it is marked, and else what this Windows used before.
fn decode(bytes: Vec<u8>) -> Option<String> {
    let wide = |of: fn([u8; 2]) -> u16| bytes[2..].as_chunks().0.iter().map(|b| of(*b)).collect::<Vec<_>>();
    match bytes {
        _ if bytes.starts_with(&[0xff, 0xfe]) => String::from_utf16(&wide(u16::from_le_bytes)).ok(),
        _ if bytes.starts_with(&[0xfe, 0xff]) => String::from_utf16(&wide(u16::from_be_bytes)).ok(),
        _ => String::from_utf8(bytes).or_else(|e| old_text(e.as_bytes()).ok_or(())).ok(),
    }
}

/// Text in the old encoding of this computer, such as 1251 for Russian.
fn old_text(bytes: &[u8]) -> Option<String> {
    let length = i32::try_from(bytes.len()).ok()?;
    // No encoding makes more units of UTF-16 than it has bytes.
    let mut wide = vec![0u16; bytes.len()];
    // SAFETY: both buffers live through the call and are as long as it is told.
    let written =
        unsafe { MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes.as_ptr(), length, wide.as_mut_ptr(), length) };
    wide.truncate(usize::try_from(written).ok().filter(|n| *n > 0)?);
    String::from_utf16(&wide).ok()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use lofty::config::WriteOptions;
    use lofty::tag::{Tag, TagExt, TagType};

    /// A quiet second as a WAV file.
    pub fn silence() -> Vec<u8> {
        let samples = 8000u32;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + samples * 2).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1u16, 1].map(u16::to_le_bytes).concat());
        wav.extend([8000u32, 16000].map(u32::to_le_bytes).concat());
        wav.extend([2u16, 16].map(u16::to_le_bytes).concat());
        wav.extend(b"data");
        wav.extend((samples * 2).to_le_bytes());
        wav.resize(wav.len() + samples as usize * 2, 0);
        wav
    }

    fn find(folder: &Path, known: Vec<Entry>) -> Vec<Entry> {
        let mut all = Vec::new();
        scan(folder, known, |batch| {
            all.extend(batch);
            true
        })
        .unwrap();
        all
    }

    #[test]
    fn finds_music_in_folders_and_notices_changes() {
        let root = std::env::temp_dir().join(format!("pebble-files-{}", std::process::id()));
        fs::create_dir_all(root.join("Альбом")).unwrap();
        for name in ["b.WAV", "A.wav", "Альбом/c.wav"] {
            fs::write(root.join(name), silence()).unwrap();
        }
        fs::write(root.join("broken.mp3"), "not music").unwrap();
        fs::write(root.join("text.txt"), "").unwrap();
        fs::write(root.join("Альбом/cover.jpg"), "picture").unwrap();

        let mut first = find(&root, Vec::new());
        let titles: Vec<_> = first.iter().map(|e| e.track.title.as_str()).collect();
        assert_eq!(titles, ["A", "b", "broken", "c"]);
        assert_eq!(first.iter().map(|e| e.track.duration_ms).collect::<Vec<_>>(), [1000, 1000, 0, 1000]);
        assert_eq!(first.iter().map(|e| e.track.position).collect::<Vec<_>>(), [0, 1, 2, 3]);
        let path = |e: &Entry| path_of(&e.track.uri).unwrap().to_owned();
        assert_eq!(path(&first[1]), root.join("b.WAV"));
        assert_eq!(cover(&path(&first[3])).as_deref(), Some(b"picture".as_slice()));
        assert_eq!(cover(&path(&first[0])), None);

        for entry in &mut first {
            entry.track.title = "remembered".into();
        }
        fs::write(root.join("broken.mp3"), "still not music").unwrap();
        let titles: Vec<_> = find(&root, first).into_iter().map(|e| e.track.title).collect();
        assert_eq!(titles, ["remembered", "remembered", "broken", "remembered"]);

        fs::remove_dir_all(&root).unwrap();
        assert!(scan(&root, Vec::new(), |_| true).is_err());
    }

    #[test]
    fn reads_lyrics_in_and_beside_a_file() {
        let folder = std::env::temp_dir().join(format!("pebble-words-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.wav");
        fs::write(&path, silence()).unwrap();
        assert!(lyrics(&path).is_empty());
        let mut tag = Tag::new(TagType::Id3v2);
        tag.insert_text(ItemKey::UnsyncLyrics, "inside".into());
        tag.save_to_path(&path, WriteOptions::default()).unwrap();
        assert_eq!(lyrics(&path), ["inside"]);
        fs::write(folder.join("a.lrc"), "beside").unwrap();
        assert_eq!(lyrics(&path), ["beside", "inside"]);
        fs::write(folder.join("a.lrc"), vec![b'a'; MAX_LYRICS as usize + 1]).unwrap();
        assert_eq!(lyrics(&path), ["inside"]);
        fs::remove_dir_all(&folder).unwrap();
        assert!(lyrics(&path).is_empty());
    }

    #[test]
    fn reads_texts_in_common_encodings() {
        let wide = |of: fn(u16) -> [u8; 2]| "\u{feff}Да".encode_utf16().flat_map(of).collect::<Vec<_>>();
        for bytes in ["\u{feff}Да".into(), wide(u16::to_le_bytes), wide(u16::to_be_bytes)] {
            assert_eq!(decode(bytes).unwrap().trim_start_matches('\u{feff}'), "Да");
        }
        assert_eq!(decode(vec![0xff, 0xfe, 0x00, 0xd8]), None);
        // What this gives depends on the computer, but never less than letters.
        if let Some(text) = decode(vec![b'a', 0xc4, 0xe0]) {
            assert!(text.starts_with('a') && !text.contains('\u{fffd}'));
        }
        assert_eq!(old_text(b""), None);
    }

    #[test]
    fn spotify_songs_are_not_files() {
        assert_eq!(path_of("spotify:track:abc"), None);
        assert_eq!(path_of(r"file:C:\a.mp3"), Some(Path::new(r"C:\a.mp3")));
    }
}
