import com.android.apksig.ApkSigner;
import com.android.apksig.ApkVerifier;
import java.io.File;
import java.io.FileInputStream;
import java.security.KeyStore;
import java.security.PrivateKey;
import java.security.cert.X509Certificate;
import java.util.Collections;
import java.util.zip.ZipFile;

/**
 * Signs an APK and checks the result: Sign in.apk out.apk keystore. The password
 * comes from the environment, because other programs can read the arguments.
 */
class Sign {
    @SuppressWarnings("deprecation") // The newer builder only adds key types that are not used here.
    public static void main(String[] args) throws Exception {
        // Debug keys have the same password on every computer.
        boolean own = System.getenv("PEBBLE_KEYSTORE") != null;
        char[] password = (own ? System.getenv("PEBBLE_KEYSTORE_PASSWORD") : "android").toCharArray();
        KeyStore store = KeyStore.getInstance(new File(args[2]), password);
        String alias = store.aliases().nextElement();
        ApkSigner.SignerConfig signer = new ApkSigner.SignerConfig.Builder("PEBBLE",
                (PrivateKey) store.getKey(alias, password),
                Collections.singletonList((X509Certificate) store.getCertificate(alias))).build();
        // Also aligns the files inside, which Android 11 and newer require.
        new ApkSigner.Builder(Collections.singletonList(signer))
                .setInputApk(new File(args[0])).setOutputApk(new File(args[1])).build().sign();
        try (ZipFile apk = new ZipFile(args[1])) {
            if (apk.stream().anyMatch(entry -> entry.getName().contains("\\"))) throw new IllegalStateException("File names with backslashes");
            if (apk.getEntry("assets/web/index.html") == null) throw new IllegalStateException("The page is missing");
        }
        ApkVerifier.Result result = new ApkVerifier.Builder(new File(args[1])).build().verify();
        if (!result.isVerified()) throw new IllegalStateException("Bad signature: " + result.getAllErrors());
    }
}
