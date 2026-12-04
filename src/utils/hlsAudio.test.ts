import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const hlsMockState = vi.hoisted(() => ({
  instances: [] as Array<{
    handlers: Map<string, Array<(...args: any[]) => void>>;
    attachMedia: ReturnType<typeof vi.fn>;
    loadSource: ReturnType<typeof vi.fn>;
    startLoad: ReturnType<typeof vi.fn>;
    recoverMediaError: ReturnType<typeof vi.fn>;
    destroy: ReturnType<typeof vi.fn>;
    emit: (event: string, ...args: any[]) => void;
  }>,
  supported: true,
}));

vi.mock('hls.js', () => {
  class MockHls {
    static Events = {
      MEDIA_ATTACHED: 'hlsMediaAttached',
      MANIFEST_PARSED: 'hlsManifestParsed',
      ERROR: 'hlsError',
    };
    static ErrorTypes = {
      NETWORK_ERROR: 'networkError',
      MEDIA_ERROR: 'mediaError',
      OTHER_ERROR: 'otherError',
    };
    static isSupported() {
      return hlsMockState.supported;
    }

    handlers = new Map<string, Array<(...args: any[]) => void>>();
    attachMedia = vi.fn();
    loadSource = vi.fn();
    startLoad = vi.fn();
    recoverMediaError = vi.fn();
    destroy = vi.fn();

    constructor(_config?: any) {
      hlsMockState.instances.push(this);
    }

    on(event: string, cb: (...args: any[]) => void) {
      const list = this.handlers.get(event) || [];
      list.push(cb);
      this.handlers.set(event, list);
    }

    emit(event: string, ...args: any[]) {
      for (const cb of this.handlers.get(event) || []) {
        cb(event, ...args);
      }
    }
  }
  return { default: MockHls };
});

import { attachAudioSource, detachAudioSource, isHlsStreamUrl, isNonRetryableHlsHttpCode } from './hlsAudio';
import { getExpirationFromUrl } from '../api/stream';

function createFakeAudio() {
  const listeners = new Map<string, Set<() => void>>();
  return {
    src: '',
    pause: vi.fn(),
    load: vi.fn(),
    removeAttribute: vi.fn(function (this: any, attr: string) {
      if (attr === 'src') this.src = '';
    }),
    addEventListener: vi.fn((ev: string, cb: () => void) => {
      if (!listeners.has(ev)) listeners.set(ev, new Set());
      listeners.get(ev)!.add(cb);
    }),
    removeEventListener: vi.fn((ev: string, cb: () => void) => {
      listeners.get(ev)?.delete(cb);
    }),
    emit(ev: string) {
      for (const cb of listeners.get(ev) || []) cb();
    },
  } as unknown as HTMLAudioElement & { emit: (ev: string) => void };
}

describe('isHlsStreamUrl', () => {
  it('detects SoundCloud HLS m3u8 URLs with query parameters', () => {
    const url = 'https://playback.media-streaming.soundcloud.cloud/tXldk3UdGVk1/aac_160k/id/playlist.m3u8?expires=1796382405&Policy=abc';
    expect(isHlsStreamUrl(url)).toBe(true);
  });

  it('respects explicit isHls flag for remote URLs', () => {
    expect(isHlsStreamUrl('https://playback.media-streaming.soundcloud.cloud/stream/123', true)).toBe(true);
  });

  it('returns false for local file://, blob:, and progressive audio URLs', () => {
    expect(isHlsStreamUrl('file:///C:/Music/song.m4a', true)).toBe(false);
    expect(isHlsStreamUrl('blob:file:///1234-5678', true)).toBe(false);
    expect(isHlsStreamUrl('https://cf-media.sndcdn.com/track.128.mp3?Policy=abc')).toBe(false);
    expect(isHlsStreamUrl('')).toBe(false);
  });
});

describe('isNonRetryableHlsHttpCode', () => {
  it('marks 401/403/404/410 as non-retryable and 5xx/undefined as retryable', () => {
    expect(isNonRetryableHlsHttpCode(401)).toBe(true);
    expect(isNonRetryableHlsHttpCode(403)).toBe(true);
    expect(isNonRetryableHlsHttpCode(404)).toBe(true);
    expect(isNonRetryableHlsHttpCode(410)).toBe(true);
    expect(isNonRetryableHlsHttpCode(500)).toBe(false);
    expect(isNonRetryableHlsHttpCode(503)).toBe(false);
    expect(isNonRetryableHlsHttpCode(undefined)).toBe(false);
  });
});

describe('getExpirationFromUrl', () => {
  it('returns the earliest expiry when both SoundCloud expires (+2h) and Policy AWS:EpochTime (+4.5m) exist', () => {
    const policyJson = JSON.stringify({
      Statement: [{ Condition: { DateLessThan: { 'AWS:EpochTime': 1796378994 } } }],
    });
    const policyB64 = Buffer.from(policyJson).toString('base64');
    const url = `https://playback.media-streaming.soundcloud.cloud/MVjyDvvXv0aX/aac_160k/id/playlist.m3u8?expires=1796386074&Policy=${policyB64}&Signature=xyz`;
    expect(getExpirationFromUrl(url)).toBe(1796378994);
  });

  it('parses SoundCloud expires query param when Policy is absent', () => {
    const url = 'https://playback.media-streaming.soundcloud.cloud/tXldk3UdGVk1/aac_160k/id/playlist.m3u8?expires=1796382405&Signature=xyz';
    expect(getExpirationFromUrl(url)).toBe(1796382405);
  });

  it('parses YouTube expire query param', () => {
    expect(getExpirationFromUrl('https://rr1---sn.googlevideo.com/videoplayback?expire=1800000123&itag=251')).toBe(1800000123);
  });

  it('parses CloudFront Policy AWS:EpochTime when expires is absent', () => {
    const policyJson = JSON.stringify({
      Statement: [{ Condition: { DateLessThan: { 'AWS:EpochTime': 1799999000 } } }],
    });
    const policyB64 = Buffer.from(policyJson).toString('base64');
    const url = `https://cf-hls-media.sndcdn.com/playlist/test.m3u8?Policy=${policyB64}&Signature=sig`;
    expect(getExpirationFromUrl(url)).toBe(1799999000);
  });
});

describe('attachAudioSource HLS recovery & lock protection', () => {
  const prevWindow = (globalThis as any).window;

  beforeEach(() => {
    hlsMockState.instances.length = 0;
    hlsMockState.supported = true;
    (globalThis as any).window = {};
  });

  afterEach(() => {
    vi.useRealTimers();
    if (prevWindow === undefined) delete (globalThis as any).window;
    else (globalThis as any).window = prevWindow;
  });

  it('fails fast on HTTP 403 (even non-fatal) without calling startLoad', () => {
    const audio = createFakeAudio();
    const onFatalError = vi.fn();
    attachAudioSource(audio, 'https://playback.media-streaming.soundcloud.cloud/x/playlist.m3u8', {
      isHls: true,
      onFatalError,
    });
    const hls = hlsMockState.instances[0];
    hls.emit('hlsError', {
      type: 'networkError',
      details: 'manifestLoadError',
      fatal: false,
      response: { code: 403 },
    });
    expect(hls.startLoad).not.toHaveBeenCalled();
    expect(hls.destroy).toHaveBeenCalledTimes(1);
    expect(onFatalError).toHaveBeenCalledWith('networkError:manifestLoadError:HTTP_403');
  });

  it('never calls startLoad on fatal manifestLoadError before MANIFEST_PARSED', () => {
    const audio = createFakeAudio();
    const onFatalError = vi.fn();
    attachAudioSource(audio, 'https://playback.media-streaming.soundcloud.cloud/x/playlist.m3u8', {
      isHls: true,
      onFatalError,
    });
    const hls = hlsMockState.instances[0];
    hls.emit('hlsError', {
      type: 'networkError',
      details: 'manifestLoadError',
      fatal: true,
    });
    expect(hls.startLoad).not.toHaveBeenCalled();
    expect(hls.destroy).toHaveBeenCalledTimes(1);
    expect(onFatalError).toHaveBeenCalledWith('networkError:manifestLoadError');
  });

  it('allows one startLoad recovery after MANIFEST_PARSED, then fails on second fatal error', () => {
    const audio = createFakeAudio();
    const onFatalError = vi.fn();
    attachAudioSource(audio, 'https://playback.media-streaming.soundcloud.cloud/x/playlist.m3u8', {
      isHls: true,
      onFatalError,
    });
    const hls = hlsMockState.instances[0];
    hls.emit('hlsManifestParsed');
    hls.emit('hlsError', {
      type: 'networkError',
      details: 'fragLoadError',
      fatal: true,
    });
    expect(hls.startLoad).toHaveBeenCalledTimes(1);
    expect(onFatalError).not.toHaveBeenCalled();

    hls.emit('hlsError', {
      type: 'networkError',
      details: 'fragLoadError',
      fatal: true,
    });
    expect(hls.destroy).toHaveBeenCalledTimes(1);
    expect(onFatalError).toHaveBeenCalledWith('networkError:fragLoadError');
  });

  it('triggers loadTimeout watchdog if HLS never reaches canplay, and clears it on canplay', () => {
    vi.useFakeTimers();
    const audio = createFakeAudio();
    const onFatalError = vi.fn();
    attachAudioSource(audio, 'https://playback.media-streaming.soundcloud.cloud/x/playlist.m3u8', {
      isHls: true,
      loadTimeoutMs: 5000,
      onFatalError,
    });
    vi.advanceTimersByTime(5000);
    expect(onFatalError).toHaveBeenCalledWith('loadTimeout:5000ms');

    // Когда canplay приходит вовремя, таймер снимается
    const audio2 = createFakeAudio();
    const onFatalError2 = vi.fn();
    attachAudioSource(audio2, 'https://playback.media-streaming.soundcloud.cloud/y/playlist.m3u8', {
      isHls: true,
      loadTimeoutMs: 5000,
      onFatalError: onFatalError2,
    });
    audio2.emit('canplay');
    vi.advanceTimersByTime(10000);
    expect(onFatalError2).not.toHaveBeenCalled();
    detachAudioSource(audio2);
  });
});
