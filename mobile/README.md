# Pebble for phones

The phone version of Pebble: a page (`web/`) inside a small Android app
(`android/`). Songs play on the phone itself through Spotify's Web Playback SDK,
because Soloist, the player of the Windows version, does not exist for phones.
If a phone cannot play Spotify's protected songs in an app window, Pebble
controls the Spotify app or a computer instead.

It needs Spotify Premium and your own Client ID, which can be the same as for the
Windows version. The redirect address in the Spotify dashboard stays
`http://127.0.0.1:8990/login`.

    npm run apk     # builds android/Pebble.apk (needs a JDK, not the Android SDK)
    npm run demo    # the page with a made-up Spotify, on http://127.0.0.1:8991
    npm start       # the page with the real Spotify, on http://127.0.0.1:8990
    npm test

On an iPhone the same page works from the home screen, but it has to be served
over HTTPS, and that address has to be added in the Spotify dashboard.

## Signing

`npm run apk` signs with this computer's debug key (`~/.android/debug.keystore`).
That is fine for your own phone. For an app that others install, make a key of
your own once, outside this folder:

```powershell
keytool -genkeypair -keystore "$HOME\pebble.keystore" -alias pebble -keyalg RSA -keysize 4096 -validity 10000
```

Then name it before building. The password is typed in and not written anywhere:

```powershell
$env:PEBBLE_KEYSTORE = "$HOME\pebble.keystore"
```

```powershell
$env:PEBBLE_KEYSTORE_PASSWORD = [Net.NetworkCredential]::new('', (Read-Host 'Password' -AsSecureString)).Password
```

Keep that file and its password safe and never commit them: Android only installs
an update that was signed with the same key. For the same reason an app signed
with the debug key has to be uninstalled first.
