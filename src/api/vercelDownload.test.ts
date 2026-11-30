import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);

function createMockRes() {
  const headers: Record<string, string> = {};
  let statusCode = 200;
  let body: unknown = undefined;
  let ended = false;

  const res = {
    setHeader(name: string, value: string) {
      headers[name.toLowerCase()] = value;
    },
    status(code: number) {
      statusCode = code;
      return res;
    },
    send(payload: unknown) {
      body = payload;
      ended = true;
      return res;
    },
    end() {
      ended = true;
      return res;
    },
    get statusCode() {
      return statusCode;
    },
    get headers() {
      return headers;
    },
    get body() {
      return body;
    },
    get ended() {
      return ended;
    },
  };
  return res;
}

describe('api/download-android', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-12-01T00:00:00Z'));
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('redirects 302 to .apk from latest non-draft android-v* release and caches within TTL', async () => {
    const handler = require('../../api/download-android.js');
    handler._resetCache();

    const apkUrl = 'https://github.com/Anfi1/goymusic/releases/download/android-v0.2.0/GoyMusic-Android-0.2.0.apk';
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => [
        {
          tag_name: 'v7.1.29',
          draft: false,
          prerelease: false,
          assets: [{ name: 'GoyMusic-Setup-7.1.29.exe', browser_download_url: 'https://example.com/win.exe' }],
        },
        {
          tag_name: 'android-v0.3.0',
          draft: true,
          prerelease: true,
          assets: [{ name: 'GoyMusic-Android-0.3.0.apk', browser_download_url: 'https://example.com/draft.apk' }],
        },
        {
          tag_name: 'android-v0.2.0',
          draft: false,
          prerelease: true,
          assets: [{ name: 'GoyMusic-Android-0.2.0.apk', browser_download_url: apkUrl }],
        },
        {
          tag_name: 'android-v0.1.0',
          draft: false,
          prerelease: true,
          assets: [{ name: 'GoyMusic-Android-0.1.0.apk', browser_download_url: 'https://example.com/old.apk' }],
        },
      ],
    });
    vi.stubGlobal('fetch', fetchMock);

    const res1 = createMockRes();
    await handler({}, res1);
    expect(res1.statusCode).toBe(302);
    expect(res1.headers.location).toBe(apkUrl);
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // Повторный запрос в пределах TTL берет URL из кэша без нового fetch
    vi.advanceTimersByTime(5 * 60 * 1000);
    const res2 = createMockRes();
    await handler({}, res2);
    expect(res2.statusCode).toBe(302);
    expect(res2.headers.location).toBe(apkUrl);
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // После истечения TTL (10 мин) кэш сбрасывается и fetch вызывается снова
    vi.advanceTimersByTime(6 * 60 * 1000);
    const res3 = createMockRes();
    await handler({}, res3);
    expect(res3.statusCode).toBe(302);
    expect(res3.headers.location).toBe(apkUrl);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls[0][0]).toContain('per_page=100');
  });

  it('picks the highest semver android-v* release regardless of array order', async () => {
    const handler = require('../../api/download-android.js');
    handler._resetCache();

    const highestApkUrl = 'https://github.com/Anfi1/goymusic/releases/download/android-v0.10.0/GoyMusic-Android-0.10.0.apk';
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => [
        {
          tag_name: 'android-v0.2.0',
          draft: false,
          prerelease: true,
          assets: [{ name: 'GoyMusic-Android-0.2.0.apk', browser_download_url: 'https://example.com/0.2.0.apk' }],
        },
        {
          tag_name: 'android-v0.10.0',
          draft: false,
          prerelease: true,
          assets: [{ name: 'GoyMusic-Android-0.10.0.apk', browser_download_url: highestApkUrl }],
        },
        {
          tag_name: 'android-v0.9.5',
          draft: false,
          prerelease: true,
          assets: [{ name: 'GoyMusic-Android-0.9.5.apk', browser_download_url: 'https://example.com/0.9.5.apk' }],
        },
      ],
    });
    vi.stubGlobal('fetch', fetchMock);

    const res = createMockRes();
    await handler({}, res);
    expect(res.statusCode).toBe(302);
    expect(res.headers.location).toBe(highestApkUrl);
  });

  it('falls back to page 2 when page 1 has 100 releases without android-v* .apk', async () => {
    const handler = require('../../api/download-android.js');
    handler._resetCache();

    const page1 = Array.from({ length: 100 }, (_, i) => ({
      tag_name: `v7.1.${100 - i}`,
      draft: false,
      prerelease: false,
      assets: [{ name: `GoyMusic-Setup-7.1.${100 - i}.exe`, browser_download_url: `https://example.com/win-${i}.exe` }],
    }));
    const page2ApkUrl = 'https://github.com/Anfi1/goymusic/releases/download/android-v0.1.0/GoyMusic-Android-0.1.0.apk';
    const page2 = [
      {
        tag_name: 'android-v0.1.0',
        draft: false,
        prerelease: true,
        assets: [{ name: 'GoyMusic-Android-0.1.0.apk', browser_download_url: page2ApkUrl }],
      },
    ];

    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce({ ok: true, json: async () => page1 })
      .mockResolvedValueOnce({ ok: true, json: async () => page2 });
    vi.stubGlobal('fetch', fetchMock);

    const res = createMockRes();
    await handler({}, res);
    expect(res.statusCode).toBe(302);
    expect(res.headers.location).toBe(page2ApkUrl);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls[0][0]).toContain('per_page=100');
    expect(fetchMock.mock.calls[1][0]).toContain('per_page=100');
    expect(fetchMock.mock.calls[1][0]).toContain('page=2');
  });

  it('redirects to releases page when no android-v* release with .apk exists', async () => {
    const handler = require('../../api/download-android.js');
    handler._resetCache();

    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => [
        {
          tag_name: 'v7.1.29',
          draft: false,
          prerelease: false,
          assets: [{ name: 'GoyMusic-Setup-7.1.29.exe', browser_download_url: 'https://example.com/win.exe' }],
        },
      ],
    });
    vi.stubGlobal('fetch', fetchMock);

    const res = createMockRes();
    await handler({}, res);
    expect(res.statusCode).toBe(302);
    expect(res.headers.location).toBe('https://github.com/Anfi1/goymusic/releases');
  });

  it('redirects to releases page when GitHub API fails', async () => {
    const handler = require('../../api/download-android.js');
    handler._resetCache();

    const fetchMock = vi.fn().mockResolvedValue({
      ok: false,
      status: 500,
    });
    vi.stubGlobal('fetch', fetchMock);

    const res = createMockRes();
    await handler({}, res);
    expect(res.statusCode).toBe(302);
    expect(res.headers.location).toBe('https://github.com/Anfi1/goymusic/releases');
  });
});

describe('api/share', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('uses /download/android for Android User-Agent and /download for Windows User-Agent', async () => {
    const shareHandler = require('../../api/share.js');
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok: true,
        json: async () => ({ title: 'Test Track', author_name: 'Test Artist' }),
      }),
    );

    const resAndroid = createMockRes();
    await shareHandler(
      {
        url: '/track/dQw4w9WgXcQ',
        headers: {
          'user-agent': 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/120.0.0.0 Mobile Safari/537.36',
        },
      },
      resAndroid,
    );
    expect(resAndroid.statusCode).toBe(200);
    expect(String(resAndroid.body)).toContain('id="downloadBtn" href="/download/android"');

    const resWindows = createMockRes();
    await shareHandler(
      {
        url: '/track/dQw4w9WgXcQ',
        headers: {
          'user-agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120.0.0.0 Safari/537.36',
        },
      },
      resWindows,
    );
    expect(resWindows.statusCode).toBe(200);
    expect(String(resWindows.body)).toContain('id="downloadBtn" href="/download"');
  });
});
