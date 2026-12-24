# Pebble for phones

The phone version of Pebble: a page (`web/`) inside a small Android app
(`android/`). Songs play on the phone itself through Spotify's Web Playback SDK,
because Soloist, the player of the Windows version, does not exist for phones.
If a phone cannot play Spotify's protected songs in an app window, Pebble
controls the Spotify app or a computer instead.

It needs Spotify Premium and the same Client ID as the Windows version. The
redirect address in the Spotify dashboard stays `http://127.0.0.1:8990/login`.

    npm run apk     # builds android/Pebble.apk (needs a JDK, not the Android SDK)
    npm run demo    # the page with a made-up Spotify, on http://127.0.0.1:8991
    npm start       # the page with the real Spotify, on http://127.0.0.1:8990
    npm test

`npm run apk` signs with this computer's debug key (`~/.android/debug.keystore`).
Updates only install over an app that was signed with the same key. It also fills
in the Client ID saved by the Windows version, so do not hand that file to others
unless they may use your Spotify app.

On an iPhone the same page works from the home screen, but it has to be served
over HTTPS, and that address has to be added in the Spotify dashboard.
