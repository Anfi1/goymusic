package com.goymusic.app;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.webkit.CookieManager;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

import androidx.webkit.WebSettingsCompat;
import androidx.webkit.WebViewFeature;

import java.util.Collections;

public class LoginActivity extends Activity {

    // как у кнопки Sign in на music.youtube.com: после входа в Google youtube.com/signin выставляет куки YouTube,
    // без этого шага Google возвращает на YT Music неавторизованным
    private static final String SIGN_IN_URL = "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&uilel=3&passive=true"
            + "&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26app%3Ddesktop%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F";

    private WebView webView;
    private boolean retried;
    private final Handler handler = new Handler(Looper.getMainLooper());
    // Google может выставить куки youtube.com уже после загрузки music.youtube.com (фоновым запросом),
    // поэтому одного onPageFinished мало: проверяем раз в секунду, пока окно открыто
    private final Runnable poll = new Runnable() {
        @Override
        public void run() {
            if (!checkSignedIn()) handler.postDelayed(this, 1000);
        }
    };

    @SuppressLint("SetJavaScriptEnabled")
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        webView = new WebView(this);
        setContentView(webView);

        WebSettings settings = webView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        // Google не пускает вход из WebView: прячем "wv" в UA и заголовок X-Requested-With
        settings.setUserAgentString(settings.getUserAgentString().replace("; wv", ""));
        if (WebViewFeature.isFeatureSupported(WebViewFeature.REQUESTED_WITH_HEADER_ALLOW_LIST)) {
            WebSettingsCompat.setRequestedWithHeaderOriginAllowList(settings, Collections.emptySet());
        }
        CookieManager.getInstance().setAcceptThirdPartyCookies(webView, true);

        webView.setWebViewClient(new WebViewClient() {
            // мобильная YT Music пробует открыть приложение через intent://, WebView на этом застревает
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                String scheme = request.getUrl().getScheme();
                return !"https".equals(scheme) && !"http".equals(scheme);
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                checkSignedIn();
            }
        });

        handler.postDelayed(poll, 1000);
        webView.loadUrl(SIGN_IN_URL);
    }

    private boolean checkSignedIn() {
        if (isFinishing()) return true;
        String url = webView.getUrl();
        if (url == null || !url.startsWith(AuthPlugin.YT_URL)) return false;
        String cookies = CookieManager.getInstance().getCookie(AuthPlugin.YT_URL);
        if (cookies == null || !cookies.contains("SAPISID=")) {
            // вошли в Google, но оказались на YT Music без входа: один раз проходим обработчик сами
            String google = CookieManager.getInstance().getCookie("https://accounts.google.com");
            if (!retried && google != null && google.contains("SAPISID=")) {
                retried = true;
                webView.loadUrl(SIGN_IN_URL);
            }
            return false;
        }
        CookieManager.getInstance().flush();
        setResult(RESULT_OK);
        finish();
        return true;
    }

    @Override
    protected void onDestroy() {
        handler.removeCallbacks(poll);
        super.onDestroy();
    }

    @Override
    public void onBackPressed() {
        if (webView.canGoBack()) {
            webView.goBack();
        } else {
            setResult(RESULT_CANCELED);
            finish();
        }
    }
}
