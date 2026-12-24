package app.pebble.phone;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.webkit.CookieManager;
import android.webkit.PermissionRequest;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebChromeClient;
import android.webkit.WebMessage;
import android.webkit.WebMessagePort;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import org.json.JSONException;
import org.json.JSONObject;

/** Shows the page from mobile/web and does for it what a page cannot do. */
public final class MainActivity extends Activity {
    private static final String TAG = "Pebble";
    /** Google keeps this name free for files inside an app. It counts as a secure origin. */
    private static final String HOST = "appassets.androidplatform.net";
    private static final String ORIGIN = "https://" + HOST;
    private static final String PLAYER_HOST = "sdk.scdn.co";
    /** The page may open these in the browser, and nothing else. */
    private static final List<String> LINKS = Arrays.asList("accounts.spotify.com", "developer.spotify.com", "open.spotify.com");

    /** The one window, for the playback service. Only used on the main thread. */
    private static MainActivity current;

    private FrameLayout frame;
    private AwakeWebView web;
    private WebMessagePort port;
    private Vault vault;
    private SignInServer signIn;
    private JSONObject insets = new JSONObject();

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        current = this;
        vault = new Vault(this);
        signIn = new SignInServer(query -> runOnUiThread(() -> signedIn(query)));
        frame = new FrameLayout(this);
        setContentView(frame);
        drawBehindSystemBars();
        frame.setOnApplyWindowInsetsListener((view, all) -> measureInsets(all));
        openPage();
    }

    private void openPage() {
        web = new AwakeWebView(this);
        web.setBackgroundColor(getColor(R.color.background));
        web.setOverScrollMode(View.OVER_SCROLL_NEVER);
        WebSettings settings = web.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setMediaPlaybackRequiresUserGesture(false);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        limitTextSize(getResources().getConfiguration());
        // Spotify's player lives in a frame of its own and keeps its settings there.
        CookieManager.getInstance().setAcceptThirdPartyCookies(web, true);
        web.setWebViewClient(new Pages());
        web.setWebChromeClient(new Permissions());
        frame.addView(web, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        web.loadUrl(ORIGIN + "/index.html?app=android");
    }

    // ------------------------------------------------------------ the page

    private final class Pages extends WebViewClient {
        @Override
        public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
            Uri url = request.getUrl();
            return HOST.equals(url.getHost()) ? readAsset(url.getPath()) : null;
        }

        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            // The window only ever shows Pebble itself; frames are left alone.
            return request.isForMainFrame() && !HOST.equals(request.getUrl().getHost());
        }

        @Override
        public void onPageStarted(WebView view, String url, Bitmap icon) {
            if (view == web) port = null;
        }

        @Override
        public void onPageFinished(WebView view, String url) {
            // Can be called again for the same page, which already has its port.
            if (view == web && port == null && url.startsWith(ORIGIN + "/")) connect();
        }

        @Override
        public void onReceivedHttpError(WebView view, WebResourceRequest request, WebResourceResponse response) {
            // How long Spotify wants to be left alone. Spotify does not let the page read this itself.
            if (view != web || response.getStatusCode() != 429 || response.getResponseHeaders() == null) return;
            for (Map.Entry<String, String> header : response.getResponseHeaders().entrySet()) {
                if (!"retry-after".equalsIgnoreCase(header.getKey())) continue;
                tellLimit(request.getUrl().toString(), header.getValue());
            }
        }

        @Override
        public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
            // Android took the memory back. Start the page again instead of crashing.
            if (view != web) return true;
            port = null;
            frame.removeView(web);
            web.destroy();
            PlaybackService.show(MainActivity.this, null);
            openPage();
            return true;
        }
    }

    private WebResourceResponse readAsset(String path) {
        String name = path == null ? "" : path.substring(1);
        try {
            // Assets are read from inside the app package, so ".." leads nowhere.
            InputStream file = getAssets().open("web/" + name);
            return new WebResourceResponse(typeOf(name), "utf-8", file);
        } catch (IOException missing) {
            return new WebResourceResponse("text/plain", "utf-8", 404, "Not Found",
                    Collections.<String, String>emptyMap(), new ByteArrayInputStream(new byte[0]));
        }
    }

    private static String typeOf(String name) {
        switch (name.substring(name.lastIndexOf('.') + 1)) {
            case "html": return "text/html";
            case "js": return "text/javascript";
            case "css": return "text/css";
            case "svg": return "image/svg+xml";
            case "png": return "image/png";
            default: return "application/octet-stream";
        }
    }

    private static final class Permissions extends WebChromeClient {
        @Override
        public void onPermissionRequest(PermissionRequest request) {
            // Spotify's songs are protected, and playing those has to be allowed.
            String host = request.getOrigin().getHost();
            boolean known = HOST.equals(host) || PLAYER_HOST.equals(host);
            if (known && Arrays.asList(request.getResources()).contains(PermissionRequest.RESOURCE_PROTECTED_MEDIA_ID)) {
                request.grant(new String[] {PermissionRequest.RESOURCE_PROTECTED_MEDIA_ID});
            } else {
                request.deny();
            }
        }
    }

    // ------------------------------------------------- talking to the page

    /** A private port, so that frames of other sites cannot reach this class. */
    private void connect() {
        WebMessagePort[] ports = web.createWebMessageChannel();
        port = ports[0];
        port.setWebMessageCallback(new WebMessagePort.WebMessageCallback() {
            @Override
            public void onMessage(WebMessagePort from, WebMessage message) {
                try {
                    receive(new JSONObject(message.getData()));
                } catch (JSONException broken) {
                    // The exception quotes the message, which may hold the sign-in.
                    Log.w(TAG, "Unreadable message from the page");
                }
            }
        });
        web.postWebMessage(new WebMessage("pebble", new WebMessagePort[] {ports[1]}), Uri.parse(ORIGIN));
        try {
            send(new JSONObject().put("t", "init").put("saved", vault.load()));
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
        send(insets);
    }

    private void send(JSONObject message) {
        if (port != null && message.length() > 0) port.postMessage(new WebMessage(message.toString()));
    }

    private void tellLimit(String url, String seconds) {
        try {
            send(new JSONObject().put("t", "limited").put("url", url).put("seconds", seconds));
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    void receive(JSONObject message) throws JSONException {
        switch (message.getString("t")) {
            case "save":
                vault.save(message.getString("key"), message.isNull("value") ? null : message.getString("value"));
                break;
            case "listen":
                listen(message.getString("state"));
                break;
            case "browse":
                browse(Uri.parse(message.getString("url")));
                break;
            case "now":
                boolean here = message.getBoolean("here");
                web.stayAwake(here && message.getBoolean("playing"));
                PlaybackService.show(this, here ? new Song(message) : null);
                break;
            case "bars":
                colorSystemBars(message.getBoolean("light"));
                break;
            case "leave":
                // Like closing the window on Windows: the music goes on.
                moveTaskToBack(true);
                break;
            default:
                break;
        }
    }

    /** Passes on what was pressed in the notification or on headphones. */
    static void command(String what, long ms) {
        if (current == null) return;
        try {
            current.send(new JSONObject().put("t", "do").put("what", what).put("ms", ms));
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    static void quit() {
        if (current != null) current.finishAndRemoveTask();
    }

    // -------------------------------------------------------------- sign-in

    private void listen(String state) throws JSONException {
        JSONObject reply = new JSONObject().put("t", "listening");
        try {
            reply.put("port", signIn.start(state));
        } catch (IOException e) {
            reply.put("error", String.valueOf(e.getMessage()));
        }
        send(reply);
    }

    private void signedIn(String query) {
        try {
            send(new JSONObject().put("t", "redirect").put("query", query));
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
        // Closes the browser tab, which lies on top of this window.
        startActivity(new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP));
    }

    private void browse(Uri url) {
        if (!"https".equals(url.getScheme()) || !LINKS.contains(url.getHost())) return;
        Intent intent = new Intent(Intent.ACTION_VIEW, url);
        if ("accounts.spotify.com".equals(url.getHost())) {
            // Asks the browser for a tab on top of Pebble instead of a new window.
            Bundle extras = new Bundle();
            extras.putBinder("android.support.customtabs.extra.SESSION", null);
            intent.putExtras(extras);
        }
        try {
            startActivity(intent);
        } catch (ActivityNotFoundException e) {
            Log.w(TAG, "No browser", e);
        }
    }

    // --------------------------------------------------------------- window

    @SuppressWarnings("deprecation") // The newer call only exists since Android 11.
    private void drawBehindSystemBars() {
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
        } else {
            colorSystemBars(false);
        }
        if (Build.VERSION.SDK_INT >= 29) getWindow().setNavigationBarContrastEnforced(false);
        if (Build.VERSION.SDK_INT < 35) {
            getWindow().setStatusBarColor(Color.TRANSPARENT);
            getWindow().setNavigationBarColor(Color.TRANSPARENT);
        }
    }

    /** Dark icons on the light theme and the other way around. */
    @SuppressWarnings("deprecation")
    private void colorSystemBars(boolean light) {
        if (Build.VERSION.SDK_INT >= 30) {
            int both = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
            getWindow().getInsetsController().setSystemBarsAppearance(light ? both : 0, both);
        } else {
            int behind = View.SYSTEM_UI_FLAG_LAYOUT_STABLE | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION;
            int icons = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            getWindow().getDecorView().setSystemUiVisibility(light ? behind | icons : behind);
        }
    }

    /**
     * Tells the page how much the system bars cover, and moves it above the
     * keyboard. Returns what is left for the web view, which would otherwise
     * make room for the keyboard a second time.
     */
    @SuppressWarnings("deprecation")
    private WindowInsets measureInsets(WindowInsets all) {
        int left, top, right, bottom, keyboard;
        if (Build.VERSION.SDK_INT >= 30) {
            Insets bars = all.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            left = bars.left;
            top = bars.top;
            right = bars.right;
            bottom = bars.bottom;
            keyboard = all.getInsets(WindowInsets.Type.ime()).bottom;
        } else {
            left = all.getSystemWindowInsetLeft();
            top = all.getSystemWindowInsetTop();
            right = all.getSystemWindowInsetRight();
            bottom = all.getStableInsetBottom();
            keyboard = all.getSystemWindowInsetBottom() > bottom ? all.getSystemWindowInsetBottom() : 0;
        }
        frame.setPadding(0, 0, 0, keyboard);
        float density = getResources().getDisplayMetrics().density;
        try {
            insets = new JSONObject().put("t", "insets")
                    .put("left", left / density).put("top", top / density).put("right", right / density)
                    .put("bottom", keyboard > 0 ? 0 : bottom / density);
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
        send(insets);
        if (Build.VERSION.SDK_INT < 30) return all.replaceSystemWindowInsets(left, top, right, keyboard > 0 ? 0 : bottom);
        WindowInsets.Builder rest = new WindowInsets.Builder(all).setInsets(WindowInsets.Type.ime(), Insets.NONE);
        if (keyboard > 0) {
            // The keyboard's room includes that of the navigation bar.
            Insets bars = all.getInsets(WindowInsets.Type.navigationBars());
            rest.setInsets(WindowInsets.Type.navigationBars(), Insets.of(bars.left, bars.top, bars.right, 0));
        }
        return rest.build();
    }

    /** Rows have a fixed height, so very large text is held back a little. */
    private void limitTextSize(Configuration configuration) {
        web.getSettings().setTextZoom(Math.round(100 * Math.min(configuration.fontScale, 1.3f)));
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        limitTextSize(configuration);
    }

    @Override
    @SuppressWarnings("deprecation") // The page decides what Back closes.
    public void onBackPressed() {
        if (port == null) {
            moveTaskToBack(true);
            return;
        }
        try {
            send(new JSONObject().put("t", "back"));
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        tellVisible(true);
    }

    @Override
    protected void onStop() {
        tellVisible(false);
        super.onStop();
    }

    private void tellVisible(boolean on) {
        try {
            send(new JSONObject().put("t", "visible").put("on", on));
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    @Override
    protected void onDestroy() {
        signIn.stop();
        port = null;
        PlaybackService.show(this, null);
        frame.removeAllViews();
        web.destroy();
        if (current == this) current = null;
        super.onDestroy();
    }
}
