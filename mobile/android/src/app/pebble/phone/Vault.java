package app.pebble.phone;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.util.Log;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.util.Map;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Keeps the page's settings. The refresh token works like a password, so it is
 * encrypted with a key that never leaves the phone's Android Keystore.
 */
final class Vault {
    private static final String SECRET = "refresh";
    private static final String KEY_NAME = "pebble";
    private static final String STORE = "AndroidKeyStore";
    private static final int IV_LENGTH = 12;

    private final SharedPreferences settings;

    Vault(Context context) {
        settings = context.getSharedPreferences("pebble", Context.MODE_PRIVATE);
    }

    JSONObject load() throws JSONException {
        JSONObject all = new JSONObject();
        for (Map.Entry<String, ?> entry : settings.getAll().entrySet()) {
            String value = String.valueOf(entry.getValue());
            if (entry.getKey().equals(SECRET)) value = decrypt(value);
            all.put(entry.getKey(), value == null ? JSONObject.NULL : value);
        }
        return all;
    }

    void save(String key, String value) {
        String kept = value != null && key.equals(SECRET) ? encrypt(value) : value;
        SharedPreferences.Editor editor = settings.edit();
        if (kept == null) {
            editor.remove(key);
        } else {
            editor.putString(key, kept);
        }
        editor.apply();
    }

    /** Null when the phone has no working Keystore; the sign-in then ends with the app. */
    private static String encrypt(String text) {
        try {
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.ENCRYPT_MODE, key());
            byte[] iv = cipher.getIV();
            byte[] secret = cipher.doFinal(text.getBytes(StandardCharsets.UTF_8));
            byte[] both = new byte[iv.length + secret.length];
            System.arraycopy(iv, 0, both, 0, iv.length);
            System.arraycopy(secret, 0, both, iv.length, secret.length);
            return Base64.encodeToString(both, Base64.NO_WRAP);
        } catch (GeneralSecurityException | java.io.IOException | RuntimeException e) {
            Log.w("Pebble", "Could not encrypt the sign-in", e);
            return null;
        }
    }

    private static String decrypt(String text) {
        try {
            byte[] both = Base64.decode(text, Base64.NO_WRAP);
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.DECRYPT_MODE, key(), new GCMParameterSpec(128, both, 0, IV_LENGTH));
            return new String(cipher.doFinal(both, IV_LENGTH, both.length - IV_LENGTH), StandardCharsets.UTF_8);
        } catch (GeneralSecurityException | java.io.IOException | RuntimeException e) {
            Log.w("Pebble", "Could not read the sign-in", e);
            return null;
        }
    }

    private static SecretKey key() throws GeneralSecurityException, java.io.IOException {
        KeyStore store = KeyStore.getInstance(STORE);
        store.load(null);
        SecretKey kept = (SecretKey) store.getKey(KEY_NAME, null);
        if (kept != null) return kept;
        KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE);
        generator.init(new KeyGenParameterSpec.Builder(KEY_NAME, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build());
        return generator.generateKey();
    }
}
