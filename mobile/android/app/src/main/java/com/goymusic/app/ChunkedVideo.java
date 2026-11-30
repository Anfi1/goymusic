package com.goymusic.app;

import android.net.Uri;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.Executor;
import java.util.concurrent.Executors;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * googlevideo отдаёт диапазон до ~10 МБ на полной скорости (мегабайты в секунду), а больший режет до ~30 КБ/с,
 * почти до скорости воспроизведения. Медиа-стек WebView всегда просит «от позиции до конца файла», поэтому у
 * длинного трека (больше ~10 минут) и старт, и каждая перемотка ждали данные секундами. Такой запрос отдаём
 * сами: ответ тот же (206 на весь запрошенный диапазон), а внутри он качается подряд кусками по 10 МБ.
 */
final class ChunkedVideo {
    private static final long CHUNK = 10_000_000;
    private static final Pattern RANGE = Pattern.compile("bytes=(\\d+)-(\\d*)");
    private static final Executor SPARE = Executors.newSingleThreadExecutor();

    static WebResourceResponse intercept(WebResourceRequest request) {
        Uri url = request.getUrl();
        String host = url.getHost();
        if (!"GET".equals(request.getMethod()) || host == null || !host.endsWith(".googlevideo.com") || !"/videoplayback".equals(url.getPath())) return null;
        long size = parseLong(url.getQueryParameter("clen"));
        if (size <= 0 || url.getQueryParameter("range") != null) return null;

        Map<String, String> headers = new HashMap<>();
        String range = null;
        for (Map.Entry<String, String> h : request.getRequestHeaders().entrySet()) {
            if (h.getKey().equalsIgnoreCase("Range")) range = h.getValue();
            else headers.put(h.getKey(), h.getValue());
        }
        long from = 0;
        long to = size - 1;
        if (range != null) {
            Matcher m = RANGE.matcher(range);
            if (!m.matches()) return null;
            from = Long.parseLong(m.group(1));
            if (!m.group(2).isEmpty()) to = Math.min(to, Long.parseLong(m.group(2)));
        }
        // короткий трек googlevideo и так отдаёт быстро. У длинного берём и короткие хвосты: им нужно
        // запасное соединение отсюда, своё WebView открывало бы заново
        if (from > to || size <= CHUNK) return null;

        Chunks body = new Chunks(url.toString(), headers, to);
        try {
            // первый кусок открываем сразу: статус ответа элементу нужен настоящий
            int code = body.open(from);
            if (code != 206) {
                // протухшая ссылка и прочие отказы уходят элементу как есть: их ловит восстановление в плеере
                String reason = body.reason();
                body.close();
                return new WebResourceResponse("text/plain", null, code, reason, null, new ByteArrayInputStream(new byte[0]));
            }
            spare(url.toString(), headers);
            Map<String, String> out = new HashMap<>();
            out.put("Content-Range", "bytes " + from + "-" + to + "/" + size);
            out.put("Accept-Ranges", "bytes");
            out.put("Cache-Control", "no-store");
            return new WebResourceResponse(body.contentType(), null, 206, "Partial Content", out, body);
        } catch (IOException e) {
            body.close();
            // сеть упала: пусть WebView сходит сам и получит свою ошибку
            return null;
        }
    }

    /**
     * Запасное соединение в пул HttpURLConnection: перемотка рвёт текущее (недочитанный кусок не переиспользовать),
     * и без запаса каждая ждала бы новые TCP и TLS, это сотни миллисекунд на мобильной сети
     */
    private static void spare(String url, Map<String, String> headers) {
        SPARE.execute(() -> {
            try (InputStream in = connect(url, headers, "bytes=0-0").getInputStream()) {
                while (in.read() != -1) {
                }
            } catch (IOException ignored) {
            }
        });
    }

    /**
     * Таймауты короче детектора зависания в плеере (9 с): соединение из пула могло умереть молча (NAT мобильной сети),
     * и тогда чтение висело бы без ответа. Ошибка чтения дешевле: WebView сам перезапросит с той же позиции
     */
    private static HttpURLConnection connect(String url, Map<String, String> headers, String range) throws IOException {
        HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
        for (Map.Entry<String, String> h : headers.entrySet()) c.setRequestProperty(h.getKey(), h.getValue());
        c.setRequestProperty("Range", range);
        c.setConnectTimeout(5_000);
        c.setReadTimeout(5_000);
        return c;
    }

    private static long parseLong(String s) {
        try {
            return s == null ? -1 : Long.parseLong(s);
        } catch (NumberFormatException e) {
            return -1;
        }
    }

    /**
     * Тело ответа: куски по CHUNK подряд, следующий открывается, когда дочитан текущий. Позиции абсолютные, с нуля:
     * WebView сам применяет Range к перехваченному ответу и пропускает (skip) байты до начала диапазона.
     * Пропуск только двигает позицию, а заранее открытый кусок как раз с неё и начинается.
     */
    private static final class Chunks extends InputStream {
        private final String url;
        private final Map<String, String> headers;
        private final long end;
        private long pos;
        private long chunkFrom;
        private long chunkEnd;
        private HttpURLConnection conn;
        private InputStream in;

        Chunks(String url, Map<String, String> headers, long end) {
            this.url = url;
            this.headers = headers;
            this.end = end;
        }

        int open(long from) throws IOException {
            chunkFrom = from;
            chunkEnd = Math.min(end, from + CHUNK - 1);
            conn = connect(url, headers, "bytes=" + from + "-" + chunkEnd);
            return conn.getResponseCode();
        }

        String contentType() {
            return conn.getContentType();
        }

        String reason() {
            try {
                String r = conn.getResponseMessage();
                return r == null || r.isEmpty() ? "Error" : r;
            } catch (IOException e) {
                return "Error";
            }
        }

        @Override
        public long skip(long n) {
            long skipped = Math.max(0, Math.min(n, end + 1 - pos));
            pos += skipped;
            return skipped;
        }

        @Override
        public int read() throws IOException {
            byte[] b = new byte[1];
            return read(b, 0, 1) == -1 ? -1 : b[0] & 0xff;
        }

        @Override
        public int read(byte[] b, int off, int len) throws IOException {
            if (pos > end) return -1;
            // открытый кусок не с той позиции (WebView пропустил не столько, сколько ждали): переоткрываем
            if (conn != null && in == null && chunkFrom != pos) close();
            if (conn == null && open(pos) != 206) throw new IOException("googlevideo " + conn.getResponseCode());
            if (in == null) in = conn.getInputStream();
            int n = in.read(b, off, (int) Math.min(len, chunkEnd - pos + 1));
            if (n < 0) throw new IOException("googlevideo: chunk ended early");
            pos += n;
            if (pos > chunkEnd) close();
            return n;
        }

        @Override
        public void close() {
            HttpURLConnection c = conn;
            InputStream s = in;
            conn = null;
            in = null;
            // дочитанный кусок отдаёт соединение обратно в пул, брошенный (перемотка, смена трека) рвём
            boolean done = pos > chunkEnd;
            try {
                if (s != null) s.close();
            } catch (IOException ignored) {
            }
            if (c != null && !done) c.disconnect();
        }
    }
}
