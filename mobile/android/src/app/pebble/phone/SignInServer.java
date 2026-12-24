package app.pebble.phone;

import java.io.IOException;
import java.io.InputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;

/**
 * Waits on this phone for the browser to come back from Spotify's sign-in
 * page. The same address as the Windows version, so nothing has to be changed
 * in the Spotify dashboard.
 */
final class SignInServer {
    interface Listener {
        /** Gets the query of the redirect; called on a background thread. */
        void onRedirect(String query);
    }

    private static final int PORT = 8990;
    private static final int LIMIT_MS = 5 * 60 * 1000;
    private static final int LONGEST_REQUEST = 16 * 1024;

    private final Listener listener;
    private ServerSocket server;

    SignInServer(Listener listener) {
        this.listener = listener;
    }

    /** Returns the port. A newer sign-in replaces one that is still waiting. */
    synchronized int start(String state) throws IOException {
        stop();
        ServerSocket fresh = open(PORT);
        server = fresh;
        fresh.setSoTimeout(LIMIT_MS);
        Thread thread = new Thread(() -> run(fresh, state), "sign-in");
        thread.setDaemon(true);
        thread.start();
        return fresh.getLocalPort();
    }

    synchronized void stop() {
        if (server == null) return;
        try {
            server.close();
        } catch (IOException ignored) {
            // It is gone either way.
        }
        server = null;
    }

    private static ServerSocket open(int port) throws IOException {
        InetAddress here = InetAddress.getByAddress(new byte[] {127, 0, 0, 1});
        ServerSocket socket = new ServerSocket();
        try {
            socket.setReuseAddress(true);
            socket.bind(new InetSocketAddress(here, port));
            return socket;
        } catch (IOException busy) {
            socket.close();
            // Spotify accepts any port on 127.0.0.1 for this kind of sign-in.
            if (port != 0) return open(0);
            throw busy;
        }
    }

    private void run(ServerSocket waiting, String state) {
        try (ServerSocket socket = waiting) {
            while (true) {
                String query;
                try (Socket browser = socket.accept()) {
                    query = answer(browser, state);
                } catch (SocketTimeoutException tooLate) {
                    return;
                } catch (IOException e) {
                    if (socket.isClosed()) return;
                    continue;
                }
                if (query != null) {
                    listener.onRedirect(query);
                    return;
                }
            }
        } catch (IOException ignored) {
            // Closing failed; nothing waits any more.
        }
    }

    /** Returns the query if this is the expected redirect. Anything else is ignored. */
    private static String answer(Socket browser, String state) throws IOException {
        browser.setSoTimeout(2000);
        InputStream input = browser.getInputStream();
        StringBuilder line = new StringBuilder();
        for (int c; (c = input.read()) != -1 && c != '\r' && c != '\n' && line.length() < LONGEST_REQUEST;) line.append((char) c);
        String query = queryOf(line.toString(), state);
        boolean good = query != null && ("&" + query).contains("&code=");
        String text = query == null ? "Nothing here."
                : good ? "Signed in. You can go back to Pebble." : "Sign-in did not finish. Go back to Pebble and try again.";
        String page = "<!DOCTYPE html><meta name=viewport content='width=device-width'><title>Pebble</title>"
                + "<body style='font:18px system-ui;background:#1f1d26;color:#fff;padding:20vh 24px;text-align:center'><p>" + text + "</p>"
                + (query == null ? "" : "<p><a style='color:#ba98ff' href='pebble-phone://open'>Back to Pebble</a></p>");
        byte[] body = page.getBytes(StandardCharsets.UTF_8);
        String head = "HTTP/1.1 " + (query == null ? "404 Not Found" : "200 OK")
                + "\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: " + body.length
                + "\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n";
        browser.getOutputStream().write(head.getBytes(StandardCharsets.US_ASCII));
        browser.getOutputStream().write(body);
        browser.getOutputStream().flush();
        return query;
    }

    /** Null unless the request answers the sign-in with this state. */
    static String queryOf(String line, String state) {
        String start = "GET /login?";
        if (!line.startsWith(start)) return null;
        String query = line.substring(start.length()).split(" ", 2)[0];
        return !state.isEmpty() && ("&" + query + "&").contains("&state=" + state + "&") ? query : null;
    }
}
