# Security

Please report a hole privately: **Security** > **Report a vulnerability** on this
repository's GitHub page. Do not open a public issue for it. Only the newest
version gets fixes.

Never send or post any of these, not even in a private report:

- the `.pebble` folder in your user folder, or anything from it
- a Soloist key, a Soloist log or a Spotify token
- an Android signing key

If a Soloist key got out, delete it on the
[Soloist page](https://developer.spotify.com/dashboard/soloist). If a sign-in got
out, remove your app on [spotify.com/account/apps](https://www.spotify.com/account/apps).

## What Pebble relies on

- The sign-in uses PKCE in your own browser. Pebble has no client secret, and the
  answer is only taken on `127.0.0.1` and with the right `state`.
- The sign-in is kept by Windows Credential Manager or encrypted with a key from
  the Android Keystore.
- Soloist is downloaded over HTTPS and only installed if Windows confirms that
  Spotify signed it.
- The Android app shows only its own files. Its content security policy allows
  scripts from the app and from Spotify's player, and connections to Spotify.
- The parts from Maven that build the Android app are checked against fixed
  SHA-256 hashes, and Rust crates against `Cargo.lock`.
