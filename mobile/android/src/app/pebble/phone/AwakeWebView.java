package app.pebble.phone;

import android.content.Context;
import android.view.View;
import android.webkit.WebView;

/** A page that is not slowed down in the background while it plays music. */
final class AwakeWebView extends WebView {
    private boolean awake;
    private int visibility = View.VISIBLE;

    AwakeWebView(Context context) {
        super(context);
    }

    void stayAwake(boolean on) {
        if (awake == on) return;
        awake = on;
        super.onWindowVisibilityChanged(on ? View.VISIBLE : visibility);
    }

    @Override
    protected void onWindowVisibilityChanged(int visibility) {
        this.visibility = visibility;
        super.onWindowVisibilityChanged(awake ? View.VISIBLE : visibility);
    }
}
