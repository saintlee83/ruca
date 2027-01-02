package dev.ruca.mobile;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.util.AtomicFile;
import android.view.View;
import android.view.WindowManager;
import android.webkit.JavascriptInterface;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import org.json.JSONObject;
import java.io.File;
import java.io.FileOutputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

public final class MainActivity extends Activity {
    static { System.loadLibrary("ruca_mobile"); }
    private static native String page();
    private static native String request(String action, String value, String saved);
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    // Keep the key alias for devices that retain access to an existing pairing record.
    private static final String ALIAS = "dev.orca.rustmobile.host";
    private WebView web;
    private AtomicFile store;
    private volatile boolean closed;
    private boolean pageReady, paused;
    private long generation;
    private String invitation;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        if (getActionBar() != null) getActionBar().hide();
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        store = new AtomicFile(new File(getNoBackupFilesDir(), "paired-host"));
        web = new WebView(this);
        web.setVisibility(View.INVISIBLE);
        web.setSaveEnabled(false);
        web.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        web.getSettings().setJavaScriptEnabled(true);
        web.getSettings().setAllowFileAccess(false);
        web.getSettings().setAllowContentAccess(false);
        web.getSettings().setBlockNetworkLoads(true);
        web.setWebViewClient(new WebViewClient() {
            @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest req) { return true; }
        });
        web.addJavascriptInterface(new Bridge(), "rucaNative");
        setContentView(web);
        receive(getIntent());
        web.setOnApplyWindowInsetsListener((view,insets) -> {
            view.setPadding(insets.getSystemWindowInsetLeft(), insets.getSystemWindowInsetTop(), insets.getSystemWindowInsetRight(), insets.getSystemWindowInsetBottom());
            return insets.consumeSystemWindowInsets();
        });
        web.loadDataWithBaseURL("https://ruca.invalid/", page(), "text/html", "utf-8", null);
    }

    @Override protected void onNewIntent(Intent intent) { super.onNewIntent(intent); receive(intent); }
    private void receive(Intent intent) {
        Uri uri = intent.getData();
        if (uri == null || !"pair".equalsIgnoreCase(uri.getHost()) || uri.toString().length() > 132096) return;
        String scheme = uri.getScheme();
        if (!"ruca".equalsIgnoreCase(scheme) && !"orca".equalsIgnoreCase(scheme)) return;
        invitation = uri.toString();
        setIntent(new Intent(this,MainActivity.class));
        if (pageReady && !paused) dispatch("home", "");
    }

    public final class Bridge {
        @JavascriptInterface public void send(String action, String value) {
            runOnUiThread(() -> {
                if (closed) return;
                pageReady = true;
                dispatch(action, value);
            });
        }
    }

    private void dispatch(String action, String value) {
        if (paused || closed) return;
        long requestID = ++generation;
        WORK.execute(() -> {
            if (closed) return;
            try {
                String saved = (action.equals("reset-all") || action.equals("confirm-reset")) ? "" : readProfile();
                String next = action;
                String input = value;
                while (true) {
                    JSONObject reply = new JSONObject(request(next, input, saved));
                    if (reply.optBoolean("erase")) forgetProfile();
                    if (reply.has("save")) {
                        saved = reply.getString("save");
                        writeProfile(saved);
                    }
                    if (!reply.has("next") || closed) {
                        display(reply.getString("view"), requestID);
                        return;
                    }
                    next = reply.getString("next");
                    input = "";
                }
            } catch (Exception ex) {
                display("<h1>Protected storage unavailable</h1><p>Unlock the phone and retry.</p><button data-action='home'>Retry</button><button data-action='confirm-reset'>Clear saved hosts…</button>", requestID);
            }
        });
    }

    private void display(String html, long requestID) {
        runOnUiThread(() -> {
            if (closed || paused || generation != requestID) return;
            String offered = invitation;
            String script = "window.rucaView(" + JSONObject.quote(html) + ");false;";
            if (offered != null) script += "window.rucaOffer(" + JSONObject.quote(offered) + ")";
            web.evaluateJavascript(script, result -> {
                if (closed || paused || generation != requestID) return;
                if (!"true".equals(result) && !"false".equals(result)) return;
                web.setVisibility(View.VISIBLE);
                if ("true".equals(result) && offered != null && offered.equals(invitation)) invitation = null;
            });
        });
    }

    private SecretKey key(boolean create) throws Exception {
        KeyStore keys = KeyStore.getInstance("AndroidKeyStore");
        keys.load(null);
        SecretKey key = (SecretKey) keys.getKey(ALIAS, null);
        if (key != null) return key;
        if (!create) throw new java.security.KeyStoreException("Missing key");
        KeyGenerator gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        gen.init(new KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build());
        return gen.generateKey();
    }

    private String readProfile() throws Exception {
        byte[] bytes;
        try { bytes = store.readFully(); }
        catch (java.io.FileNotFoundException e) { if (!store.getBaseFile().exists()) return ""; throw e; }
        if (bytes.length < 28) throw new java.io.IOException("Invalid credential record");
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.DECRYPT_MODE, key(false), new GCMParameterSpec(128, bytes, 0, 12));
        return new String(cipher.doFinal(bytes, 12, bytes.length-12), StandardCharsets.UTF_8);
    }

    private void forgetProfile() throws Exception {
        store.delete();
        if (store.getBaseFile().exists()) throw new java.io.IOException("Could not remove credential");
        KeyStore keys = KeyStore.getInstance("AndroidKeyStore");
        keys.load(null);
        if (keys.containsAlias(ALIAS)) keys.deleteEntry(ALIAS);
    }

    private void writeProfile(String profile) throws Exception {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key(true));
        byte[] iv = cipher.getIV();
        if (iv.length != 12) throw new java.security.GeneralSecurityException("Unexpected IV");
        byte[] ciphertext = cipher.doFinal(profile.getBytes(StandardCharsets.UTF_8));
        byte[] record = ByteBuffer.allocate(iv.length + ciphertext.length).put(iv).put(ciphertext).array();
        FileOutputStream file = store.startWrite();
        try { file.write(record); store.finishWrite(file); }
        catch (Exception e) { store.failWrite(file); throw e; }
        if (!java.util.Arrays.equals(record, store.readFully())) throw new java.io.IOException("Credential was not committed");
    }

    @Override protected void onPause() { paused = true; generation++; web.setVisibility(View.INVISIBLE); web.onPause(); super.onPause(); }
    @Override protected void onResume() {
        super.onResume(); paused = false; web.onResume();
        if (pageReady) dispatch("home", "");
    }
    @Override protected void onDestroy() {
        closed = true; web.removeJavascriptInterface("rucaNative"); web.destroy(); super.onDestroy();
    }
}
