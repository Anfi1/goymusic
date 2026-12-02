package com.goymusic.app;

import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebView;
import com.getcapacitor.BridgeActivity;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import com.getcapacitor.BridgeWebViewClient;

public class MainActivity extends BridgeActivity {
    @Override
    public void onCreate(Bundle savedInstanceState) {
        registerPlugin(AuthPlugin.class);
        registerPlugin(ScAuthPlugin.class);
        registerPlugin(AppUpdaterPlugin.class);
        asLink(getIntent());
        super.onCreate(savedInstanceState);
        getBridge().setWebViewClient(new BridgeWebViewClient(getBridge()) {
            @Override
            public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
                WebResourceResponse chunked = ChunkedVideo.intercept(request);
                return chunked != null ? chunked : super.shouldInterceptRequest(view, request);
            }
        });
    }

    @Override
    protected void onNewIntent(Intent intent) {
        asLink(intent);
        super.onNewIntent(intent);
    }

    /** «Поделиться» ссылкой из другого приложения превращаем в обычное открытие ссылки: дальше его разбирает appUrlOpen */
    private static void asLink(Intent intent) {
        if (intent == null || !Intent.ACTION_SEND.equals(intent.getAction())) return;
        String text = intent.getStringExtra(Intent.EXTRA_TEXT);
        Matcher m = text == null ? null : Pattern.compile("https?://\\S+").matcher(text);
        if (m == null || !m.find()) return;
        intent.setAction(Intent.ACTION_VIEW);
        intent.setData(Uri.parse(m.group()));
    }
}
