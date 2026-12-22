package com.goymusic.app;

import android.app.Activity;
import android.content.Intent;
import android.webkit.CookieManager;

import androidx.activity.result.ActivityResult;

import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.ActivityCallback;
import com.getcapacitor.annotation.CapacitorPlugin;

import org.json.JSONObject;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Iterator;

// Куки YouTube живут в CookieManager WebView: он сам сохраняет их между запусками.
@CapacitorPlugin(name = "AuthBridge")
public class AuthPlugin extends Plugin {

    static final String YT_URL = "https://music.youtube.com";
    static final String YT_API_URL = "https://www.youtube.com";

    @PluginMethod
    public void loginWithGoogle(PluginCall call) {
        Intent intent = new Intent(getContext(), LoginActivity.class);
        startActivityForResult(call, intent, "handleLoginResult");
    }

    @ActivityCallback
    private void handleLoginResult(PluginCall call, ActivityResult result) {
        if (call == null) return;
        boolean ok = result.getResultCode() == Activity.RESULT_OK;
        call.resolve(cookieResult(ok));
    }

    @PluginMethod
    public void getCookies(PluginCall call) {
        call.resolve(cookieResult(true));
    }

    // browser.json десктопа (формат ytmusicapi), положенный в files/ приложения, например через adb push.
    @PluginMethod
    public void importCookieFile(PluginCall call) {
        File file = new File(getContext().getExternalFilesDir(null), "browser.json");
        if (!file.exists()) {
            call.resolve(cookieResult(true));
            return;
        }
        try {
            JSONObject json = new JSONObject(new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8));
            String header = null;
            for (Iterator<String> it = json.keys(); it.hasNext(); ) {
                String key = it.next();
                if (key.equalsIgnoreCase("cookie")) header = json.getString(key);
            }
            if (header == null) throw new Exception("no cookie field in browser.json");
            CookieManager cm = CookieManager.getInstance();
            // без Expires кука сессионная, а Capacitor чистит сессионные на каждом старте
            String expires = "; Expires=" + new java.util.Date(System.currentTimeMillis() + 400L * 86400000L).toGMTString();
            for (String pair : header.split(";")) {
                String p = pair.trim();
                if (p.isEmpty() || !p.contains("=")) continue;
                // __Host- куки запрещают атрибут Domain
                String attrs = (p.startsWith("__Host-") ? "; Path=/; Secure" : "; Domain=.youtube.com; Path=/; Secure") + expires;
                cm.setCookie("https://www.youtube.com", p + attrs);
            }
            cm.flush();
            file.delete();
            call.resolve(cookieResult(true));
        } catch (Exception e) {
            call.reject("Cookie import failed: " + e.getMessage());
        }
    }

    @PluginMethod
    public void logout(PluginCall call) {
        CookieManager.getInstance().removeAllCookies(value -> {
            CookieManager.getInstance().flush();
            call.resolve(cookieResult(true));
        });
    }

    private JSObject cookieResult(boolean ok) {
        // youtubei.js шлет запросы на www.youtube.com, и CapacitorCookieManager берет куки с этого хоста:
        // берем SAPISID оттуда же, чтобы подпись SAPISIDHASH совпадала с реальным Cookie-заголовком.
        CookieManager cm = CookieManager.getInstance();
        String cookies = cm.getCookie(YT_API_URL);
        if (cookies == null || !cookies.contains("SAPISID=")) {
            cookies = cm.getCookie(YT_URL);
        }
        boolean loggedIn = ok && cookies != null && cookies.contains("SAPISID=");
        JSObject ret = new JSObject();
        ret.put("cookies", loggedIn ? cookies : "");
        ret.put("loggedIn", loggedIn);
        return ret;
    }
}
