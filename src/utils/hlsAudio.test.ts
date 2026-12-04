import { describe, expect, it } from 'vitest';
import { isHlsStreamUrl } from './hlsAudio';
import { getExpirationFromUrl } from '../api/stream';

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

describe('getExpirationFromUrl', () => {
  it('parses SoundCloud expires query param', () => {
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
