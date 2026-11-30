package com.goymusic.app;

import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.net.Uri;
import android.os.Build;
import android.os.SystemClock;
import android.provider.Settings;

import androidx.core.content.FileProvider;

import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;

import java.io.BufferedInputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Нативный автообновлятор APK: скачивает релиз с GitHub в cacheDir/updates и запускает установщик через FileProvider.
 */
@CapacitorPlugin(name = "AppUpdater")
public class AppUpdaterPlugin extends Plugin {

    private static final int MAX_REDIRECTS = 5;
    private static final int CONNECT_TIMEOUT_MS = 15_000;
    private static final int READ_TIMEOUT_MS = 30_000;
    private static final long PROGRESS_THROTTLE_MS = 100L;
    private static final String PREFS_NAME = "app_updater";
    private static final String KEY_PENDING_APK = "pending_apk";

    private final ExecutorService executor = Executors.newSingleThreadExecutor();
    private final AtomicBoolean downloading = new AtomicBoolean(false);
    private volatile String pendingApkPath;

    @PluginMethod
    public void downloadAndInstall(PluginCall call) {
        String rawUrl = call.getString("url");
        String rawFileName = call.getString("fileName");

        if (rawUrl == null || rawUrl.trim().isEmpty()) {
            call.reject("Missing url");
            return;
        }
        String safeName = sanitizeFileName(rawFileName);
        if (safeName == null) {
            call.reject("Invalid fileName");
            return;
        }

        URL initialUrl;
        try {
            initialUrl = new URL(rawUrl.trim());
        } catch (Exception e) {
            call.reject("Invalid url");
            return;
        }
        if (!isAllowedUrl(initialUrl)) {
            call.reject("URL host is not allowed");
            return;
        }

        if (!downloading.compareAndSet(false, true)) {
            call.reject("Download already in progress");
            return;
        }

        executor.execute(() -> {
            HttpURLConnection conn = null;
            File tempFile = null;
            try {
                File updatesDir = getUpdatesDir();
                if (!updatesDir.exists() && !updatesDir.mkdirs()) {
                    throw new IOException("Cannot create updates directory");
                }
                cleanDirectory(updatesDir);
                clearPendingApk();

                File targetFile = new File(updatesDir, safeName);
                String dirCanonical = updatesDir.getCanonicalPath() + File.separator;
                if (!targetFile.getCanonicalPath().startsWith(dirCanonical)) {
                    throw new SecurityException("Path traversal detected");
                }
                tempFile = new File(updatesDir, safeName + ".part");
                if (!tempFile.getCanonicalPath().startsWith(dirCanonical)) {
                    throw new SecurityException("Path traversal detected");
                }

                conn = openValidatedConnection(initialUrl);
                int status = conn.getResponseCode();
                if (status != HttpURLConnection.HTTP_OK) {
                    throw new IOException("HTTP " + status);
                }

                long total = conn.getContentLengthLong();
                long downloaded = 0L;
                int lastPercent = -1;
                long lastEmitAt = 0L;

                try (InputStream in = new BufferedInputStream(conn.getInputStream());
                     FileOutputStream out = new FileOutputStream(tempFile)) {
                    byte[] buf = new byte[16 * 1024];
                    int n;
                    while ((n = in.read(buf)) != -1) {
                        out.write(buf, 0, n);
                        downloaded += n;
                        int percent = total > 0 ? (int) Math.min(100L, (downloaded * 100L) / total) : 0;
                        long now = SystemClock.elapsedRealtime();
                        if (percent != lastPercent || now - lastEmitAt >= PROGRESS_THROTTLE_MS) {
                            lastPercent = percent;
                            lastEmitAt = now;
                            emitProgress(downloaded, total, percent);
                        }
                    }
                    out.flush();
                }

                if (targetFile.exists() && !targetFile.delete()) {
                    throw new IOException("Cannot replace existing APK");
                }
                if (!tempFile.renameTo(targetFile)) {
                    throw new IOException("Cannot finalize downloaded APK");
                }
                tempFile = null;

                emitProgress(downloaded, total > 0 ? total : downloaded, 100);

                if (!canInstallPackages()) {
                    savePendingApk(targetFile);
                    openUnknownSourcesSettings();
                    JSObject res = new JSObject();
                    res.put("status", "needs_permission");
                    call.resolve(res);
                    return;
                }

                launchInstaller(targetFile);
                JSObject res = new JSObject();
                res.put("status", "installing");
                call.resolve(res);
            } catch (Exception e) {
                if (tempFile != null && tempFile.exists()) {
                    tempFile.delete();
                }
                call.reject("Update download failed: " + e.getMessage());
            } finally {
                if (conn != null) {
                    conn.disconnect();
                }
                downloading.set(false);
            }
        });
    }

    @PluginMethod
    public void canRequestPackageInstalls(PluginCall call) {
        JSObject res = new JSObject();
        res.put("granted", canInstallPackages());
        call.resolve(res);
    }

    @PluginMethod
    public void installPending(PluginCall call) {
        File file = loadPendingApk();
        if (file == null) {
            JSObject res = new JSObject();
            res.put("status", "none");
            call.resolve(res);
            return;
        }
        if (!canInstallPackages()) {
            if (Boolean.TRUE.equals(call.getBoolean("openSettings", false))) {
                openUnknownSourcesSettings();
            }
            JSObject res = new JSObject();
            res.put("status", "needs_permission");
            call.resolve(res);
            return;
        }
        try {
            clearPendingApk();
            launchInstaller(file);
            JSObject res = new JSObject();
            res.put("status", "installing");
            call.resolve(res);
        } catch (Exception e) {
            call.reject("Install failed: " + e.getMessage());
        }
    }

    private File getUpdatesDir() {
        return new File(getContext().getCacheDir(), "updates");
    }

    private static void cleanDirectory(File dir) {
        File[] files = dir.listFiles();
        if (files == null) return;
        for (File f : files) {
            if (f.isFile()) {
                f.delete();
            }
        }
    }

    private static String sanitizeFileName(String raw) {
        if (raw == null) return null;
        String trimmed = raw.trim();
        if (trimmed.isEmpty() || trimmed.contains("/") || trimmed.contains("\\") || trimmed.contains("..")) {
            return null;
        }
        String sanitized = trimmed.replaceAll("[^A-Za-z0-9._-]", "_");
        if (!sanitized.matches("^[A-Za-z0-9._-]+$")) return null;
        if (sanitized.length() <= 4 || !sanitized.toLowerCase(Locale.ROOT).endsWith(".apk")) {
            return null;
        }
        return sanitized;
    }

    private static boolean isAllowedUrl(URL url) {
        if (url == null) return false;
        if (!"https".equalsIgnoreCase(url.getProtocol())) return false;
        String host = url.getHost();
        if (host == null || host.isEmpty()) return false;
        String lower = host.toLowerCase(Locale.ROOT);
        return "github.com".equals(lower) || lower.endsWith(".githubusercontent.com");
    }

    private static HttpURLConnection openValidatedConnection(URL initialUrl) throws IOException {
        URL current = initialUrl;
        for (int hops = 0; hops <= MAX_REDIRECTS; hops++) {
            if (!isAllowedUrl(current)) {
                throw new SecurityException("Redirected to disallowed host");
            }
            HttpURLConnection conn = (HttpURLConnection) current.openConnection();
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(CONNECT_TIMEOUT_MS);
            conn.setReadTimeout(READ_TIMEOUT_MS);
            conn.setRequestProperty("User-Agent", "GoyMusic-Android");
            int code = conn.getResponseCode();
            if (code == HttpURLConnection.HTTP_MOVED_PERM
                    || code == HttpURLConnection.HTTP_MOVED_TEMP
                    || code == HttpURLConnection.HTTP_SEE_OTHER
                    || code == 307
                    || code == 308) {
                String location = conn.getHeaderField("Location");
                conn.disconnect();
                if (location == null || location.trim().isEmpty()) {
                    throw new IOException("Redirect without Location header");
                }
                current = new URL(current, location.trim());
                continue;
            }
            return conn;
        }
        throw new IOException("Too many redirects");
    }

    private void emitProgress(long downloaded, long total, int percent) {
        JSObject data = new JSObject();
        data.put("downloaded", downloaded);
        data.put("total", total);
        data.put("percent", percent);
        notifyListeners("downloadProgress", data);
    }

    private boolean canInstallPackages() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return true;
        return getContext().getPackageManager().canRequestPackageInstalls();
    }

    private void openUnknownSourcesSettings() {
        Context ctx = getContext();
        Intent intent = new Intent(
                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.parse("package:" + ctx.getPackageName())
        );
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        ctx.startActivity(intent);
    }

    private void launchInstaller(File apkFile) {
        Context ctx = getContext();
        Uri contentUri = FileProvider.getUriForFile(ctx, ctx.getPackageName() + ".fileprovider", apkFile);
        Intent intent = new Intent(Intent.ACTION_VIEW);
        intent.setDataAndType(contentUri, "application/vnd.android.package-archive");
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
        ctx.startActivity(intent);
    }

    private void savePendingApk(File file) {
        String path = file.getAbsolutePath();
        pendingApkPath = path;
        SharedPreferences prefs = getContext().getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
        prefs.edit().putString(KEY_PENDING_APK, path).apply();
    }

    private void clearPendingApk() {
        pendingApkPath = null;
        SharedPreferences prefs = getContext().getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
        prefs.edit().remove(KEY_PENDING_APK).apply();
    }

    private File loadPendingApk() {
        String path = pendingApkPath;
        if (path == null) {
            SharedPreferences prefs = getContext().getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
            path = prefs.getString(KEY_PENDING_APK, null);
        }
        if (path == null) return null;
        File file = new File(path);
        try {
            File updatesDir = getUpdatesDir();
            String dirCanonical = updatesDir.getCanonicalPath() + File.separator;
            if (!file.isFile() || !file.getCanonicalPath().startsWith(dirCanonical)) {
                clearPendingApk();
                return null;
            }
            return file;
        } catch (IOException e) {
            clearPendingApk();
            return null;
        }
    }
}
