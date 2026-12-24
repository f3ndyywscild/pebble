package app.pebble.phone;

import org.json.JSONException;
import org.json.JSONObject;

/** What this phone plays, as the page reports it. */
final class Song {
    final String title;
    final String artist;
    final String cover;
    final long duration;
    final long position;
    final boolean playing;

    Song(JSONObject message) throws JSONException {
        title = message.getString("title");
        artist = message.getString("artist");
        cover = message.getString("cover");
        duration = message.getLong("duration");
        position = message.getLong("position");
        playing = message.getBoolean("playing");
    }
}
