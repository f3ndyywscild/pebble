package app.pebble.phone;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.drawable.Icon;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.os.SystemClock;
import android.util.Log;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Keeps Pebble alive while it plays in the background, and shows the controls
 * in the notification and on the lock screen. It is what the tray icon is on
 * Windows.
 */
public final class PlaybackService extends Service {
    private static final String CHANNEL = "playback";
    private static final int NOTIFICATION = 1;
    private static final String QUIT = "quit";
    /** Paused for this long, Pebble gives its place in the notifications back. */
    private static final long IDLE_MS = 10 * 60 * 1000;
    private static final long WAKE_LIMIT_MS = 60 * 60 * 1000;

    /** What should be shown; null for nothing. Only used on the main thread. */
    private static Song song;
    private static PlaybackService running;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final Runnable giveUp = this::stopSelf;
    private final ExecutorService loader = Executors.newSingleThreadExecutor();
    private MediaSession session;
    private PowerManager.WakeLock wakeLock;
    private String coverUrl = "";
    private Bitmap cover;

    /** Unplugged headphones must not turn into a loud phone. */
    private final BroadcastReceiver unplugged = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            MainActivity.command("pause", 0);
        }
    };

    static void show(Context context, Song next) {
        song = next;
        if (running != null) {
            running.update();
        } else if (next != null && next.playing) {
            try {
                context.startForegroundService(new Intent(context, PlaybackService.class));
            } catch (IllegalStateException refused) {
                // Started from another device while Pebble was in the background.
                // It still plays; the controls appear once Pebble is opened.
                Log.w("Pebble", "Android did not allow the player notification", refused);
            }
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        running = this;
        NotificationChannel channel = new NotificationChannel(CHANNEL, "Player", NotificationManager.IMPORTANCE_LOW);
        channel.setShowBadge(false);
        getSystemService(NotificationManager.class).createNotificationChannel(channel);
        wakeLock = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "pebble:playing");
        wakeLock.setReferenceCounted(false);
        session = new MediaSession(this, "Pebble");
        session.setSessionActivity(openPebble());
        session.setCallback(new MediaSession.Callback() {
            @Override public void onPlay() { MainActivity.command("resume", 0); }
            @Override public void onPause() { MainActivity.command("pause", 0); }
            @Override public void onStop() { MainActivity.command("pause", 0); }
            @Override public void onSkipToNext() { MainActivity.command("next", 0); }
            @Override public void onSkipToPrevious() { MainActivity.command("previous", 0); }
            @Override public void onSeekTo(long ms) { MainActivity.command("seek", ms); }
            @Override public void onCustomAction(String action, android.os.Bundle extras) {
                if (QUIT.equals(action)) MainActivity.quit();
            }
        });
        session.setActive(true);
        registerReceiver(unplugged, new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY));
        // Already here, because Android ends apps whose service stops before it did this.
        stayInFront();
    }

    private void stayInFront() {
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIFICATION, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        } else {
            startForeground(NOTIFICATION, notification());
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int id) {
        // Android wants this again for every start, also those by the buttons.
        stayInFront();
        String action = intent == null ? null : intent.getAction();
        if (QUIT.equals(action)) {
            MainActivity.quit();
        } else if (action != null) {
            MainActivity.command(action, 0);
        }
        update();
        return START_NOT_STICKY;
    }

    @SuppressWarnings("WakelockTimeout")
    private void update() {
        main.removeCallbacks(giveUp);
        if (song == null) {
            stopSelf();
            return;
        }
        if (song.playing) {
            wakeLock.acquire(Math.max(song.duration, WAKE_LIMIT_MS));
        } else {
            if (wakeLock.isHeld()) wakeLock.release();
            main.postDelayed(giveUp, IDLE_MS);
        }
        loadCover(song.cover);
        session.setMetadata(new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, song.title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, song.artist)
                .putLong(MediaMetadata.METADATA_KEY_DURATION, song.duration)
                .putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, cover)
                .build());
        session.setPlaybackState(new PlaybackState.Builder()
                .setActions(PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE | PlaybackState.ACTION_PLAY_PAUSE
                        | PlaybackState.ACTION_SKIP_TO_NEXT | PlaybackState.ACTION_SKIP_TO_PREVIOUS
                        | PlaybackState.ACTION_SEEK_TO | PlaybackState.ACTION_STOP)
                .addCustomAction(QUIT, "Quit", android.R.drawable.ic_menu_close_clear_cancel)
                .setState(song.playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED,
                        song.position, song.playing ? 1 : 0, SystemClock.elapsedRealtime())
                .build());
        getSystemService(NotificationManager.class).notify(NOTIFICATION, notification());
    }

    private Notification notification() {
        boolean playing = song != null && song.playing;
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.status)
                .setContentTitle(song == null ? "Pebble" : song.title)
                .setContentText(song == null ? "" : song.artist)
                .setLargeIcon(cover)
                .setContentIntent(openPebble())
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setCategory(Notification.CATEGORY_TRANSPORT)
                .setOngoing(playing)
                .setShowWhen(false)
                .addAction(button(android.R.drawable.ic_media_previous, "Previous", "previous"))
                .addAction(playing
                        ? button(android.R.drawable.ic_media_pause, "Pause", "pause")
                        : button(android.R.drawable.ic_media_play, "Play", "resume"))
                .addAction(button(android.R.drawable.ic_media_next, "Next", "next"))
                .addAction(button(android.R.drawable.ic_menu_close_clear_cancel, "Quit", QUIT))
                .setStyle(new Notification.MediaStyle().setMediaSession(session.getSessionToken()).setShowActionsInCompactView(0, 1, 2))
                .build();
    }

    private Notification.Action button(int icon, String label, String action) {
        return new Notification.Action.Builder(Icon.createWithResource(this, icon), label, action(action)).build();
    }

    private PendingIntent action(String name) {
        Intent intent = new Intent(this, PlaybackService.class).setAction(name);
        return PendingIntent.getForegroundService(this, 0, intent, PendingIntent.FLAG_IMMUTABLE);
    }

    private PendingIntent openPebble() {
        return PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
    }

    private void loadCover(String url) {
        if (url.equals(coverUrl)) return;
        coverUrl = url;
        cover = null;
        if (!url.startsWith("https://")) return;
        loader.execute(() -> {
            Bitmap loaded = fetch(url);
            main.post(() -> {
                if (loaded == null || running != this || !url.equals(coverUrl)) return;
                cover = loaded;
                update();
            });
        });
    }

    private static Bitmap fetch(String url) {
        try {
            HttpURLConnection connection = (HttpURLConnection) new URL(url).openConnection();
            connection.setConnectTimeout(8000);
            connection.setReadTimeout(8000);
            try (InputStream input = connection.getInputStream()) {
                return BitmapFactory.decodeStream(input);
            } finally {
                connection.disconnect();
            }
        } catch (IOException e) {
            return null; // The notification does without a picture.
        }
    }

    @Override
    public void onDestroy() {
        running = null;
        main.removeCallbacks(giveUp);
        unregisterReceiver(unplugged);
        loader.shutdownNow();
        if (wakeLock.isHeld()) wakeLock.release();
        session.release();
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
