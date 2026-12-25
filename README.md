# Pebble

A small, fast Spotify player for Windows and Android. No account with us, no
servers of ours, no tracking: Pebble only talks to Spotify and, if you open the
lyrics on Windows, to lrclib.net.

![Pebble on Windows](docs/windows.png)
![The large view of a song](docs/windows-song.png)

![Pebble on a phone](docs/phone.png)

(The songs, playlists and covers in the pictures are made up.)

- Liked songs, playlists and search
- On Windows also pages for albums and artists: click an album or an artist beside
  any song. The + adds a song to the queue, to your liked songs or to a playlist,
  also a new one, and takes it out of your own playlists
- On Windows also a queue of what plays next, a heart for the current song, your
  saved albums, and a sleep timer (at the top of the queue and in the tray)
- On Windows the media keys of keyboards and headphones work, and the song shows up
  in the media controls of Windows
- On Windows the background is water: clicks and new songs send out ripples, and
  **Next** skips a pebble over it. Every song you hear to its end drops a pebble in
  the color of its cover into your **pebble jar**
- On Windows quiet sounds for the buttons, which the tray menu can switch off
- On Windows a choice of where to play (the button beside the volume): speakers,
  headphones, or Spotify on another device, which Pebble then controls
- On Windows also your own music files, in a section of their own (see below)
- On Windows also lyrics that follow the song: the microphone in the bar at the
  bottom, or Ctrl+L (see below)
- On Windows also a large view of the current song: click the cover in the bar at
  the bottom or press Ctrl+N, and Esc to go back
- A window drawn without a browser engine, with a light and a dark theme. On
  Windows its buttons and bars take their color from the cover
- Stays in the Windows tray, or in the background of your phone, while music plays

Pebble is not made, endorsed or supported by Spotify. It is a free hobby project
and, because of [Spotify's rules](https://developer.spotify.com/policy), must stay
non-commercial.

## What you need

- Spotify **Premium**
- Windows 11, or Android 8 or newer
- Your own **Client ID** from Spotify (free). Nobody else's ID is built in, and
  yours should not end up in builds that you give to others.
- On Windows also your own **Soloist key** from Spotify (free). Soloist is
  Spotify's player without a window; Pebble downloads it from Spotify and only
  runs it if Windows confirms Spotify's signature. Never share this key.

## Setting it up

1. Create an app in the [Spotify dashboard](https://developer.spotify.com/dashboard).
   Tick **Web API** and **Web Playback SDK**, and add this redirect address:
   `http://127.0.0.1:8990/login`
2. Start Pebble, paste the app's Client ID and sign in in your browser.
3. On Windows, paste a key from the
   [Soloist page](https://developer.spotify.com/dashboard/soloist) and follow the
   last step on the screen.

## Your own files (Windows)

Choose **Files** in the sidebar and pick a folder. Pebble plays the MP3, FLAC,
M4A, OGG Vorbis and WAV files in it and in the folders inside it. They work even
while Spotify's player is still starting.

Files are kept apart from Spotify on purpose, because
[Spotify's rules](https://developer.spotify.com/policy) forbid mixing its music
with other audio: they have their own list and queue,
the search does not cover them, and one stops before the other starts.

## Lyrics (Windows)

The microphone in the bar at the bottom shows the words of the song that plays.
If they come with times, the current line lights up, and a click on a line jumps
to it. For your own files Pebble takes an `.lrc` file with the same name beside
the song or the lyrics in the song's tags, and prefers those with times. For all
other songs it asks [lrclib.net](https://lrclib.net), a free collection that
anybody can add to, so some lyrics are wrong or missing.

**This goes against Spotify's rules.** Its
[developer policy](https://developer.spotify.com/policy) does not allow showing
content from other services together with its music, and names lyrics as an
example. Spotify could therefore block your Client ID or your Soloist key. If you
do not want to risk that, leave the lyrics closed: Pebble only looks for them
while they are open. The large view has its own switch for them. It starts out
closed and stays the way you leave it.

## Building it

**Windows app** – needs [Rust](https://rustup.rs) with the MSVC build tools:

```powershell
cargo run --release
```

If the linker cannot open a file, the folder's path is too long for it. Move the
folder somewhere shorter, such as `C:\src\pebble`.

**Android app** – needs [Node](https://nodejs.org) 22 or newer and a JDK (17 or
newer) on Windows, but no Android SDK. See [mobile/README.md](mobile/README.md).

**For others** – `release.ps1` builds both apps into `dist`, without the paths of
your computer in them, together with the licences and checksums:

```powershell
powershell -ExecutionPolicy Bypass -File release.ps1
```

**Tests**

```powershell
cargo test
```

```powershell
npm test --prefix mobile
```

`npm run demo --prefix mobile` shows the phone app in a browser with a made-up
Spotify, so you can work on it without an account.

## Privacy

Pebble collects nothing and has no servers. It has no analytics, ads or crash
reports.

What it keeps, only on your device:

| | Windows | Android |
|---|---|---|
| Your sign-in (a refresh token) | Windows Credential Manager, entry "Pebble" | encrypted with a key from the Android Keystore |
| Client ID and theme | `.pebble` in your user folder | the app's private storage |
| Where your music files are, chosen sound output, button sounds on or off | `.pebble` in your user folder | – |
| Your lists from Spotify and the ID of the account they belong to, so that only changes need loading | `.pebble` in your user folder | the app's private storage |
| The pebble jar: only the colors, no songs or times | `.pebble` in your user folder | – |
| Which requests Spotify has limited, and until when | `.pebble` in your user folder | the app's private storage |
| Soloist, its key, its own sign-in and downloaded songs | `.pebble\soloist` in your user folder | – |

Your music files are only read, never changed or sent anywhere; only the title,
artist and length of a song can go to lrclib.net, as described below. Files that are
only in the cloud, for example in OneDrive, are listed by name and downloaded by
Windows when you play them.

Your password never passes through Pebble: you sign in on Spotify's page in your
browser. Pebble asks Spotify for permission to read your playlists and liked
songs and to see and control what plays. On Windows it also asks to change them,
and only does so when you add or remove a song or an album, or make a playlist. The phone app also asks for your email
address and subscription type, because Spotify's Web Playback SDK demands it.
Spotify also sends them when Pebble asks which account is signed in, but Pebble
only takes the account's ID from that answer.

What it connects to: Spotify's sign-in, Web API, picture servers and, for the
sound, Soloist (Windows) or the Web Playback SDK (Android). What Spotify learns
from that is covered by [Spotify's privacy policy](https://www.spotify.com/privacy).

On Windows, while the lyrics are open, also lrclib.net. It gets the title, the
artist and the length of the song that plays, Pebble's name and version, and, like
every server, your internet address. It gets nothing about your Spotify account.
Files with their own lyrics and files without an artist in their tags are not
looked up. Pebble keeps the lyrics only until it ends.

### Signing out and deleting everything

- **Windows**: right-click the tray icon and choose **Sign out...**. This deletes
  the sign-in, the saved lists, the pebble jar and the whole `soloist` folder. To remove the rest, quit Pebble and
  delete `.pebble` in your user folder.
- **Android**: tap the bar at the bottom, then the device name at the bottom of the
  player, then **Sign out** twice. This deletes the sign-in and the saved lists.
  Uninstalling the app deletes the rest.
- To take the permission back at Spotify, remove your app on
  [spotify.com/account/apps](https://www.spotify.com/account/apps).

## Security

Found a hole? Please read [SECURITY.md](SECURITY.md) first. Never post the
`.pebble` folder, a Soloist log, or a key in an issue.

## Licence

Pebble is under the [MIT licence](LICENSE). What it is built from is listed in
[THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt). Soloist and the Web Playback
SDK belong to Spotify, are not part of this repository, and must not be passed on
with it.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
