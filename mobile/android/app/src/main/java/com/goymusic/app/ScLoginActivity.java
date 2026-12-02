package com.goymusic.app;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Message;
import android.view.ViewGroup;
import android.webkit.CookieManager;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;

import androidx.webkit.WebSettingsCompat;
import androidx.webkit.WebViewFeature;

import java.util.Collections;
import java.util.Map;

// Нативный WebView для входа в SoundCloud: захватывает oauth_token и HttpOnly oauth_refresh_token
// через CookieManager (в отличие от JS document.cookie, он видит HttpOnly-куки) и кладет их в ScAuthPlugin.
public class ScLoginActivity extends Activity {

    static final String EXTRA_TOKEN = "token";
    static final String EXTRA_HAS_REFRESH = "hasRefreshToken";

    private static final String SIGN_IN_URL = "https://soundcloud.com/signin";
    private static final long POLL_INTERVAL_MS = 1000L;
    private static final long SETTLE_DELAY_MS = 800L;
    private static final int MAX_REFRESH_SETTLE_ATTEMPTS = 3;

    private FrameLayout rootLayout;
    private WebView webView;
    private WebView popupWebView;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private boolean settling;
    private int settleAttempts;
    private boolean finished;

    private final Runnable poll = new Runnable() {
        @Override
        public void run() {
            if (finished || isFinishing()) return;
            if (!settling) {
                checkCookies();
            }
            if (!finished && !settling) {
                handler.postDelayed(this, POLL_INTERVAL_MS);
            }
        }
    };

    private final Runnable settleCheck = new Runnable() {
        @Override
        public void run() {
            if (finished || isFinishing()) return;
            Map<String, String> cookies = readSoundCloudCookies();
            String token = cookies.get("oauth_token");
            String refresh = cookies.get("oauth_refresh_token");
            String datadome = cookies.get("datadome");

            if (token == null || token.isEmpty()) {
                settling = false;
                settleAttempts = 0;
                handler.postDelayed(poll, POLL_INTERVAL_MS);
                return;
            }

            // Для нового JWT oauth_token кука HttpOnly oauth_refresh_token иногда доезжает чуть позже
            boolean isJwt = ScAuthPlugin.isJwtToken(token);
            if (isJwt && (refresh == null || refresh.isEmpty()) && settleAttempts < MAX_REFRESH_SETTLE_ATTEMPTS) {
                settleAttempts++;
                handler.postDelayed(this, SETTLE_DELAY_MS);
                return;
            }

            finished = true;
            ScAuthPlugin.saveCredentials(getApplicationContext(), token, refresh, datadome, true);
            CookieManager.getInstance().flush();

            Intent data = new Intent();
            data.putExtra(EXTRA_TOKEN, token);
            data.putExtra(EXTRA_HAS_REFRESH, refresh != null && !refresh.isEmpty());
            setResult(RESULT_OK, data);
            finish();
        }
    };

    @SuppressLint("SetJavaScriptEnabled")
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        // Чистим только auth-куки SoundCloud, сохраняя datadome и не трогая куки Google/YouTube
        ScAuthPlugin.clearSoundCloudAuthCookies();

        rootLayout = new FrameLayout(this);
        setContentView(rootLayout);

        webView = createConfiguredWebView();
        rootLayout.addView(webView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
        ));

        webView.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                String scheme = request.getUrl().getScheme();
                return !"https".equals(scheme) && !"http".equals(scheme);
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                if (!settling && !finished) {
                    checkCookies();
                }
            }
        });

        // Поддержка popup-окон (вход через Google/Apple внутри SoundCloud)
        webView.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onCreateWindow(WebView view, boolean isDialog, boolean isUserGesture, Message resultMsg) {
                if (popupWebView != null) {
                    closePopup();
                }
                popupWebView = createConfiguredWebView();
                popupWebView.setWebViewClient(new WebViewClient() {
                    @Override
                    public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest request) {
                        String scheme = request.getUrl().getScheme();
                        return !"https".equals(scheme) && !"http".equals(scheme);
                    }
                });
                popupWebView.setWebChromeClient(new WebChromeClient() {
                    @Override
                    public void onCloseWindow(WebView window) {
                        closePopup();
                    }
                });
                rootLayout.addView(popupWebView, new FrameLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.MATCH_PARENT
                ));
                WebView.WebViewTransport transport = (WebView.WebViewTransport) resultMsg.obj;
                transport.setWebView(popupWebView);
                resultMsg.sendToTarget();
                return true;
            }
        });

        handler.postDelayed(poll, POLL_INTERVAL_MS);
        webView.loadUrl(SIGN_IN_URL);
    }

    @SuppressLint("SetJavaScriptEnabled")
    private WebView createConfiguredWebView() {
        WebView wv = new WebView(this);
        WebSettings settings = wv.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setSupportMultipleWindows(true);
        settings.setJavaScriptCanOpenWindowsAutomatically(true);
        settings.setUserAgentString(settings.getUserAgentString().replace("; wv", ""));
        if (WebViewFeature.isFeatureSupported(WebViewFeature.REQUESTED_WITH_HEADER_ALLOW_LIST)) {
            WebSettingsCompat.setRequestedWithHeaderOriginAllowList(settings, Collections.emptySet());
        }
        CookieManager.getInstance().setAcceptThirdPartyCookies(wv, true);
        return wv;
    }

    private void closePopup() {
        if (popupWebView == null) return;
        rootLayout.removeView(popupWebView);
        popupWebView.destroy();
        popupWebView = null;
    }

    private void checkCookies() {
        if (finished || isFinishing() || settling) return;
        Map<String, String> cookies = readSoundCloudCookies();
        String token = cookies.get("oauth_token");
        if (token != null && !token.isEmpty()) {
            settling = true;
            settleAttempts = 0;
            handler.removeCallbacks(poll);
            handler.postDelayed(settleCheck, SETTLE_DELAY_MS);
        }
    }

    private Map<String, String> readSoundCloudCookies() {
        CookieManager cm = CookieManager.getInstance();
        Map<String, String> merged = ScAuthPlugin.parseCookieHeader(cm.getCookie("https://m.soundcloud.com"));
        merged.putAll(ScAuthPlugin.parseCookieHeader(cm.getCookie("https://soundcloud.com")));
        return merged;
    }

    @Override
    protected void onDestroy() {
        finished = true;
        handler.removeCallbacks(poll);
        handler.removeCallbacks(settleCheck);
        closePopup();
        if (webView != null) {
            rootLayout.removeView(webView);
            webView.destroy();
            webView = null;
        }
        super.onDestroy();
    }

    @Override
    public void onBackPressed() {
        if (popupWebView != null) {
            if (popupWebView.canGoBack()) {
                popupWebView.goBack();
            } else {
                closePopup();
            }
            return;
        }
        if (webView != null && webView.canGoBack()) {
            webView.goBack();
        } else {
            setResult(RESULT_CANCELED);
            finish();
        }
    }
}
