package com.goymusic.app;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.util.Base64;
import android.webkit.CookieManager;

import androidx.activity.result.ActivityResult;

import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.ActivityCallback;
import com.getcapacitor.annotation.CapacitorPlugin;

import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.net.URLEncoder;
import java.nio.charset.StandardCharsets;
import java.util.Date;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicLong;

// Хранилище и тихое автообновление долгих сессий SoundCloud (аналог electron/scLikes.ts на ПК):
// токены живут в отдельном SharedPreferences (не стираются при выходе из Google),
// а refresh-запросы синхронизированы (single-flight), чтобы не сжечь одноразовый oauth_refresh_token.
@CapacitorPlugin(name = "ScAuth")
public class ScAuthPlugin extends Plugin {

    private static final String PREFS_NAME = "gm_sc_auth";
    private static final String KEY_OAUTH_TOKEN = "oauth_token";
    private static final String KEY_REFRESH_TOKEN = "oauth_refresh_token";
    private static final String KEY_DATADOME = "datadome";

    private static final String SC_ORIGIN = "https://soundcloud.com";
    private static final String SC_REFRESH_PROXY_URL = "https://soundcloud.com/n/api/refresh-token";
    private static final String SC_OAUTH_TOKEN_URL = "https://secure.soundcloud.com/oauth/token";
    private static final String DESKTOP_UA =
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

    private static final long PROACTIVE_REFRESH_LEEWAY_SEC = 180L;
    private static final long FRESH_COOKIE_LEEWAY_SEC = 30L;
    private static final long OAUTH_TOKEN_TTL_MS = 365L * 86400_000L;
    private static final long REFRESH_TOKEN_TTL_MS = 182L * 86400_000L;
    private static final int FETCH_TIMEOUT_MS = 15_000;

    private final ExecutorService executor = Executors.newCachedThreadPool();
    private final Object refreshLock = new Object();
    private Future<JSObject> activeRefresh = null;
    private boolean activeRefreshForced = false;
    private final AtomicLong logoutGeneration = new AtomicLong(0);

    @PluginMethod
    public void login(PluginCall call) {
        Intent intent = new Intent(getContext(), ScLoginActivity.class);
        startActivityForResult(call, intent, "handleScLoginResult");
    }

    @ActivityCallback
    private void handleScLoginResult(PluginCall call, ActivityResult result) {
        if (call == null) return;
        JSObject ret = new JSObject();
        if (result.getResultCode() == Activity.RESULT_OK && result.getData() != null) {
            String token = result.getData().getStringExtra(ScLoginActivity.EXTRA_TOKEN);
            boolean hasRefresh = result.getData().getBooleanExtra(ScLoginActivity.EXTRA_HAS_REFRESH, false);
            ret.put("ok", token != null && !token.isEmpty());
            ret.put("token", token != null ? token : "");
            ret.put("hasRefreshToken", hasRefresh);
        } else {
            ret.put("ok", false);
            ret.put("token", "");
            ret.put("hasRefreshToken", false);
        }
        call.resolve(ret);
    }

    @PluginMethod
    public void getStatus(PluginCall call) {
        SharedPreferences prefs = getPrefs(getContext());
        String token = prefs.getString(KEY_OAUTH_TOKEN, "");
        String refresh = prefs.getString(KEY_REFRESH_TOKEN, "");
        JSObject ret = new JSObject();
        ret.put("token", token != null ? token : "");
        ret.put("hasRefreshToken", refresh != null && !refresh.isEmpty());
        call.resolve(ret);
    }

    @PluginMethod
    public void setTokens(PluginCall call) {
        String token = safeTrim(call.getString("token"));
        String refreshToken = safeTrim(call.getString("refreshToken"));
        boolean replaceRefresh = Boolean.TRUE.equals(call.getBoolean("replaceRefresh", false));

        if (token.isEmpty() && refreshToken.isEmpty()) {
            JSObject ret = new JSObject();
            ret.put("ok", false);
            ret.put("hasRefreshToken", hasStoredRefresh(getContext()));
            call.resolve(ret);
            return;
        }

        SharedPreferences prefs = getPrefs(getContext());
        SharedPreferences.Editor editor = prefs.edit();
        String currentToken = safeTrim(prefs.getString(KEY_OAUTH_TOKEN, ""));
        // Не перезаписываем более свежий JWT старым, если только это не явная привязка нового refresh-токена
        if (!token.isEmpty() && (replaceRefresh || !isJwtNewer(currentToken, token))) {
            editor.putString(KEY_OAUTH_TOKEN, token);
        }
        if (!refreshToken.isEmpty()) {
            editor.putString(KEY_REFRESH_TOKEN, refreshToken);
        } else if (replaceRefresh) {
            editor.remove(KEY_REFRESH_TOKEN);
        }
        editor.apply();

        syncCookiesToWebView(getContext());

        JSObject ret = new JSObject();
        ret.put("ok", true);
        ret.put("token", safeTrim(prefs.getString(KEY_OAUTH_TOKEN, "")));
        ret.put("hasRefreshToken", hasStoredRefresh(getContext()));
        call.resolve(ret);
    }

    @PluginMethod
    public void logout(PluginCall call) {
        logoutGeneration.incrementAndGet();
        SharedPreferences prefs = getPrefs(getContext());
        prefs.edit()
                .remove(KEY_OAUTH_TOKEN)
                .remove(KEY_REFRESH_TOKEN)
                .apply();
        clearSoundCloudAuthCookies();
        JSObject ret = new JSObject();
        ret.put("ok", true);
        call.resolve(ret);
    }

    @PluginMethod
    public void refresh(PluginCall call) {
        final String failedToken = safeTrim(call.getString("failedToken"));
        final String clientId = safeTrim(call.getString("clientId"));
        final boolean force = Boolean.TRUE.equals(call.getBoolean("force", false));

        executor.execute(() -> {
            try {
                JSObject result = runSingleFlightRefresh(failedToken, clientId, force);
                call.resolve(result);
            } catch (Exception e) {
                JSObject err = new JSObject();
                err.put("status", "error");
                err.put("message", e.getMessage() != null ? e.getMessage() : "refresh failed");
                call.resolve(err);
            }
        });
    }

    private JSObject runSingleFlightRefresh(String failedToken, String clientId, boolean force) throws Exception {
        final long startGen = logoutGeneration.get();
        Future<JSObject> inFlight;
        boolean joinedNonForced = false;

        synchronized (refreshLock) {
            if (activeRefresh != null && !activeRefresh.isDone()) {
                inFlight = activeRefresh;
                joinedNonForced = force && !activeRefreshForced;
            } else {
                activeRefreshForced = force;
                activeRefresh = executor.submit(() -> performRefresh(failedToken, clientId, force, startGen));
                inFlight = activeRefresh;
            }
        }

        JSObject result = inFlight.get();

        // Если forced-вызов (после реального 401) прицепился к нефорсированному refresh и получил тот же старый токен
        if (joinedNonForced
                && logoutGeneration.get() == startGen
                && "ok".equals(result.getString("status"))
                && !failedToken.isEmpty()
                && failedToken.equals(safeTrim(result.getString("token")))) {
            return runSingleFlightRefresh(failedToken, clientId, true);
        }
        return result;
    }

    private JSObject performRefresh(String failedToken, String clientId, boolean force, long startGen) {
        try {
            if (logoutGeneration.get() != startGen) {
                return statusResult("unauthorized", "", false, "logged out");
            }

            Context ctx = getContext();
            SharedPreferences prefs = getPrefs(ctx);
            String currentToken = safeTrim(prefs.getString(KEY_OAUTH_TOKEN, ""));
            String refreshToken = safeTrim(prefs.getString(KEY_REFRESH_TOKEN, ""));
            String datadome = safeTrim(prefs.getString(KEY_DATADOME, ""));

            // Если другой вызов уже обновил токен, повторно сеть не дергаем
            if (!currentToken.isEmpty()) {
                boolean alreadyRotated = !failedToken.isEmpty() && !currentToken.equals(failedToken);
                if (alreadyRotated && !isExpiringSoon(currentToken, FRESH_COOKIE_LEEWAY_SEC)) {
                    return statusResult("ok", currentToken, !refreshToken.isEmpty(), null);
                }
                if (!force && !isExpiringSoon(currentToken, PROACTIVE_REFRESH_LEEWAY_SEC)) {
                    return statusResult("ok", currentToken, !refreshToken.isEmpty(), null);
                }
            }

            // Без oauth_refresh_token не ходим на /n/api/refresh-token: SoundCloud вернет 500 и сбросит oauth_token
            if (refreshToken.isEmpty()) {
                return statusResult("no_refresh_token", currentToken, false, null);
            }

            String tokenForCookie = !currentToken.isEmpty() ? currentToken : failedToken;
            StringBuilder cookieHeader = new StringBuilder();
            if (!tokenForCookie.isEmpty()) {
                cookieHeader.append("oauth_token=").append(tokenForCookie);
            }
            if (cookieHeader.length() > 0) cookieHeader.append("; ");
            cookieHeader.append("oauth_refresh_token=").append(refreshToken);
            if (!datadome.isEmpty()) {
                cookieHeader.append("; datadome=").append(datadome);
            }

            HttpResult proxyRes = postRequest(
                    SC_REFRESH_PROXY_URL,
                    cookieHeader.toString(),
                    null,
                    "application/json, text/plain, */*",
                    null
            );

            if (logoutGeneration.get() != startGen) {
                return statusResult("unauthorized", "", false, "logged out");
            }

            SetCookieUpdate cookies = parseSetCookies(proxyRes.setCookies);
            if (cookies.datadome != null && !cookies.datadome.isEmpty()) {
                prefs.edit().putString(KEY_DATADOME, cookies.datadome).apply();
            }

            if (proxyRes.code >= 200 && proxyRes.code < 300) {
                String finalToken = currentToken;
                if (cookies.oauthToken != null && !cookies.oauthToken.isEmpty()) {
                    if (force || !cookies.oauthToken.equals(failedToken) || !isJwtNewer(currentToken, cookies.oauthToken)) {
                        finalToken = cookies.oauthToken;
                    }
                }
                String finalRefresh = refreshToken;
                if (cookies.refreshCleared) {
                    finalRefresh = "";
                } else if (cookies.refreshToken != null && !cookies.refreshToken.isEmpty()) {
                    finalRefresh = cookies.refreshToken;
                }

                SharedPreferences.Editor editor = prefs.edit();
                if (!finalToken.isEmpty()) editor.putString(KEY_OAUTH_TOKEN, finalToken);
                if (finalRefresh.isEmpty()) editor.remove(KEY_REFRESH_TOKEN);
                else editor.putString(KEY_REFRESH_TOKEN, finalRefresh);
                editor.apply();
                syncCookiesToWebView(ctx);

                if (finalToken.isEmpty()) {
                    return statusResult("error", "", !finalRefresh.isEmpty(), "proxy returned 2xx without oauth_token");
                }
                return statusResult("ok", finalToken, !finalRefresh.isEmpty(), null);
            }

            if (proxyRes.code == 401 || cookies.refreshCleared) {
                prefs.edit().remove(KEY_REFRESH_TOKEN).apply();
                clearCookie("oauth_refresh_token");
                return statusResult("unauthorized", currentToken, false, "HTTP " + proxyRes.code);
            }

            // Fallback на прямой OAuth-эндпоинт только при 403/404, когда refresh-токен не сожжен
            if (proxyRes.code == 403 || proxyRes.code == 404) {
                String resolvedClientId = parseJwtClientId(tokenForCookie);
                if (resolvedClientId.isEmpty()) resolvedClientId = parseJwtClientId(failedToken);
                if (resolvedClientId.isEmpty()) resolvedClientId = clientId;
                return refreshViaDirectOAuth(ctx, prefs, refreshToken, resolvedClientId, startGen);
            }

            return statusResult("error", currentToken, !refreshToken.isEmpty(), "HTTP " + proxyRes.code);
        } catch (Exception e) {
            return statusResult("error", "", hasStoredRefresh(getContext()),
                    e.getMessage() != null ? e.getMessage() : "network error");
        } finally {
            synchronized (refreshLock) {
                activeRefresh = null;
                activeRefreshForced = false;
            }
        }
    }

    private JSObject refreshViaDirectOAuth(
            Context ctx,
            SharedPreferences prefs,
            String refreshToken,
            String clientId,
            long startGen
    ) throws Exception {
        if (clientId == null || clientId.isEmpty()) {
            return statusResult("error", "", true, "missing client_id for direct OAuth refresh");
        }

        String form = "grant_type=refresh_token"
                + "&client_id=" + URLEncoder.encode(clientId, "UTF-8")
                + "&refresh_token=" + URLEncoder.encode(refreshToken, "UTF-8");

        HttpResult res = postRequest(
                SC_OAUTH_TOKEN_URL,
                null,
                form,
                "application/json; charset=utf-8",
                "application/x-www-form-urlencoded; charset=UTF-8"
        );

        if (logoutGeneration.get() != startGen) {
            return statusResult("unauthorized", "", false, "logged out");
        }

        if (res.code >= 200 && res.code < 300) {
            JSONObject json = new JSONObject(res.body);
            String accessToken = safeTrim(json.optString("access_token", ""));
            String nextRefresh = safeTrim(json.optString("refresh_token", ""));
            if (accessToken.isEmpty()) {
                return statusResult("error", "", true, "OAuth response missing access_token");
            }
            SharedPreferences.Editor editor = prefs.edit();
            editor.putString(KEY_OAUTH_TOKEN, accessToken);
            if (!nextRefresh.isEmpty()) {
                editor.putString(KEY_REFRESH_TOKEN, nextRefresh);
            }
            editor.apply();
            syncCookiesToWebView(ctx);
            boolean hasRefresh = !safeTrim(prefs.getString(KEY_REFRESH_TOKEN, "")).isEmpty();
            return statusResult("ok", accessToken, hasRefresh, null);
        }

        boolean invalidGrant = false;
        if (res.code == 400 && res.body != null && !res.body.isEmpty()) {
            try {
                JSONObject errJson = new JSONObject(res.body);
                invalidGrant = "invalid_grant".equals(errJson.optString("error", ""));
            } catch (Exception ignored) {
            }
        }

        if (res.code == 401 || invalidGrant) {
            prefs.edit().remove(KEY_REFRESH_TOKEN).apply();
            clearCookie("oauth_refresh_token");
            return statusResult("unauthorized", "", false, "HTTP " + res.code);
        }

        return statusResult("error", "", true, "OAuth HTTP " + res.code);
    }

    private HttpResult postRequest(
            String urlStr,
            String cookieHeader,
            String body,
            String accept,
            String contentType
    ) throws Exception {
        HttpURLConnection conn = (HttpURLConnection) new URL(urlStr).openConnection();
        try {
            conn.setRequestMethod("POST");
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(FETCH_TIMEOUT_MS);
            conn.setReadTimeout(FETCH_TIMEOUT_MS);
            conn.setRequestProperty("User-Agent", DESKTOP_UA);
            conn.setRequestProperty("Origin", SC_ORIGIN);
            conn.setRequestProperty("Referer", SC_ORIGIN + "/");
            conn.setRequestProperty("Accept", accept);
            if (cookieHeader != null && !cookieHeader.isEmpty()) {
                conn.setRequestProperty("Cookie", cookieHeader);
            }
            if (contentType != null) {
                conn.setRequestProperty("Content-Type", contentType);
            }
            conn.setDoOutput(true);
            byte[] payload = body != null ? body.getBytes(StandardCharsets.UTF_8) : new byte[0];
            conn.setFixedLengthStreamingMode(payload.length);
            try (OutputStream os = conn.getOutputStream()) {
                if (payload.length > 0) os.write(payload);
            }

            int code = conn.getResponseCode();
            InputStream is = code >= 400 ? conn.getErrorStream() : conn.getInputStream();
            String respBody = readFully(is);

            List<String> setCookies = null;
            Map<String, List<String>> headers = conn.getHeaderFields();
            if (headers != null) {
                for (Map.Entry<String, List<String>> entry : headers.entrySet()) {
                    if (entry.getKey() != null && "set-cookie".equalsIgnoreCase(entry.getKey())) {
                        setCookies = entry.getValue();
                        break;
                    }
                }
            }
            return new HttpResult(code, respBody, setCookies);
        } finally {
            conn.disconnect();
        }
    }

    private static String readFully(InputStream is) throws Exception {
        if (is == null) return "";
        try (InputStream in = is; ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buf = new byte[4096];
            int n;
            while ((n = in.read(buf)) != -1) {
                out.write(buf, 0, n);
            }
            return out.toString("UTF-8");
        }
    }

    private static SetCookieUpdate parseSetCookies(List<String> headers) {
        SetCookieUpdate out = new SetCookieUpdate();
        if (headers == null) return out;
        boolean sawFreshRefresh = false;
        boolean sawClearedRefresh = false;
        for (String raw : headers) {
            if (raw == null || raw.isEmpty()) continue;
            String[] parts = raw.split(";");
            if (parts.length == 0) continue;
            int eq = parts[0].indexOf('=');
            if (eq <= 0) continue;
            String name = parts[0].substring(0, eq).trim();
            String value = parts[0].substring(eq + 1).trim();

            boolean expired = value.isEmpty();
            for (int i = 1; i < parts.length; i++) {
                String attr = parts[i].trim();
                String lower = attr.toLowerCase(Locale.ROOT);
                if (lower.startsWith("max-age=")) {
                    try {
                        long maxAge = Long.parseLong(attr.substring(8).trim());
                        if (maxAge <= 0) expired = true;
                    } catch (NumberFormatException ignored) {
                    }
                } else if (lower.startsWith("expires=") && lower.contains("1970")) {
                    expired = true;
                }
            }

            if ("oauth_token".equals(name)) {
                if (!expired && (out.oauthToken == null || out.oauthToken.isEmpty() || isJwtNewer(value, out.oauthToken))) {
                    out.oauthToken = value;
                }
            } else if ("oauth_refresh_token".equals(name)) {
                if (expired) {
                    sawClearedRefresh = true;
                } else {
                    sawFreshRefresh = true;
                    out.refreshToken = value;
                }
            } else if ("datadome".equals(name) && !expired) {
                out.datadome = value;
            }
        }
        out.refreshCleared = sawClearedRefresh && !sawFreshRefresh;
        return out;
    }

    static void saveCredentials(Context ctx, String token, String refreshToken, String datadome, boolean overwriteAll) {
        SharedPreferences prefs = getPrefs(ctx);
        SharedPreferences.Editor editor = prefs.edit();
        if (token != null && !token.trim().isEmpty()) {
            editor.putString(KEY_OAUTH_TOKEN, token.trim());
        }
        if (refreshToken != null && !refreshToken.trim().isEmpty()) {
            editor.putString(KEY_REFRESH_TOKEN, refreshToken.trim());
        } else if (overwriteAll) {
            editor.remove(KEY_REFRESH_TOKEN);
        }
        if (datadome != null && !datadome.trim().isEmpty()) {
            editor.putString(KEY_DATADOME, datadome.trim());
        }
        editor.apply();
        syncCookiesToWebView(ctx);
    }

    static void clearSoundCloudAuthCookies() {
        clearCookie("oauth_token");
        clearCookie("oauth_refresh_token");
        clearCookie("sc_session");
        CookieManager.getInstance().flush();
    }

    private static void clearCookie(String name) {
        CookieManager cm = CookieManager.getInstance();
        String expired = name + "=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/; Secure";
        cm.setCookie(SC_ORIGIN, expired);
        cm.setCookie(SC_ORIGIN, expired + "; Domain=.soundcloud.com");
    }

    @SuppressWarnings("deprecation")
    private static void syncCookiesToWebView(Context ctx) {
        try {
            SharedPreferences prefs = getPrefs(ctx);
            String token = safeTrim(prefs.getString(KEY_OAUTH_TOKEN, ""));
            String refresh = safeTrim(prefs.getString(KEY_REFRESH_TOKEN, ""));
            CookieManager cm = CookieManager.getInstance();
            long now = System.currentTimeMillis();
            if (!token.isEmpty()) {
                String exp = new Date(now + OAUTH_TOKEN_TTL_MS).toGMTString();
                cm.setCookie(SC_ORIGIN, "oauth_token=" + token + "; Path=/; Secure; SameSite=Lax; Expires=" + exp);
            }
            if (!refresh.isEmpty()) {
                String exp = new Date(now + REFRESH_TOKEN_TTL_MS).toGMTString();
                cm.setCookie(SC_ORIGIN, "oauth_refresh_token=" + refresh + "; Path=/; Secure; HttpOnly; SameSite=Lax; Expires=" + exp);
            }
            cm.flush();
        } catch (Exception ignored) {
        }
    }

    static Map<String, String> parseCookieHeader(String raw) {
        Map<String, String> map = new HashMap<>();
        if (raw == null || raw.isEmpty()) return map;
        for (String pair : raw.split(";")) {
            int eq = pair.indexOf('=');
            if (eq <= 0) continue;
            String k = pair.substring(0, eq).trim();
            String v = pair.substring(eq + 1).trim();
            if (!k.isEmpty()) map.put(k, v);
        }
        return map;
    }

    static boolean isJwtToken(String token) {
        return parseJwtPayload(token) != null;
    }

    private static JSONObject parseJwtPayload(String token) {
        if (token == null) return null;
        String[] parts = token.trim().split("\\.");
        if (parts.length != 3 || parts[0].isEmpty() || parts[1].isEmpty() || parts[2].isEmpty()) return null;
        try {
            byte[] decoded = Base64.decode(parts[1], Base64.URL_SAFE | Base64.NO_PADDING | Base64.NO_WRAP);
            return new JSONObject(new String(decoded, StandardCharsets.UTF_8));
        } catch (Exception e) {
            return null;
        }
    }

    private static Long parseJwtExp(String token) {
        JSONObject payload = parseJwtPayload(token);
        if (payload == null || !payload.has("exp")) return null;
        long exp = payload.optLong("exp", -1L);
        return exp > 0 ? exp : null;
    }

    private static String parseJwtClientId(String token) {
        JSONObject payload = parseJwtPayload(token);
        if (payload == null) return "";
        return safeTrim(payload.optString("client_id", ""));
    }

    private static boolean isExpiringSoon(String token, long leewaySec) {
        Long exp = parseJwtExp(token);
        if (exp == null) return false;
        return (System.currentTimeMillis() / 1000L) >= (exp - leewaySec);
    }

    private static boolean isJwtNewer(String candidate, String current) {
        Long candExp = parseJwtExp(candidate);
        Long currExp = parseJwtExp(current);
        return candExp != null && currExp != null && candExp > currExp;
    }

    private static SharedPreferences getPrefs(Context ctx) {
        return ctx.getApplicationContext().getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
    }

    private static boolean hasStoredRefresh(Context ctx) {
        return !safeTrim(getPrefs(ctx).getString(KEY_REFRESH_TOKEN, "")).isEmpty();
    }

    private static String safeTrim(String s) {
        return s == null ? "" : s.trim();
    }

    private static JSObject statusResult(String status, String token, boolean hasRefreshToken, String message) {
        JSObject ret = new JSObject();
        ret.put("status", status);
        if (token != null && !token.isEmpty()) ret.put("token", token);
        ret.put("hasRefreshToken", hasRefreshToken);
        if (message != null && !message.isEmpty()) ret.put("message", message);
        return ret;
    }

    private static final class HttpResult {
        final int code;
        final String body;
        final List<String> setCookies;

        HttpResult(int code, String body, List<String> setCookies) {
            this.code = code;
            this.body = body;
            this.setCookies = setCookies;
        }
    }

    private static final class SetCookieUpdate {
        String oauthToken;
        String refreshToken;
        String datadome;
        boolean refreshCleared;
    }
}
