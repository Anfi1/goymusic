import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { warmStreamConnection, resetWarmedHostsForTests } from './stream';

describe('warmStreamConnection', () => {
    const originalFetch = globalThis.fetch;

    beforeEach(() => {
        resetWarmedHostsForTests();
    });

    afterEach(() => {
        globalThis.fetch = originalFetch;
    });

    it('warms googlevideo host with range=0-0, cors/omit and drains arrayBuffer', async () => {
        const arrayBuffer = vi.fn().mockResolvedValue(new ArrayBuffer(1));
        const fetchMock = vi.fn().mockResolvedValue({ arrayBuffer });
        globalThis.fetch = fetchMock as unknown as typeof fetch;

        const url = 'https://rr1---sn-ojq4f5-5p.googlevideo.com/videoplayback?expire=1800000000&itag=251';
        expect(warmStreamConnection(url, 1_000)).toBe(true);
        expect(fetchMock).toHaveBeenCalledTimes(1);
        expect(fetchMock).toHaveBeenCalledWith(`${url}&range=0-0`, { mode: 'cors', credentials: 'omit' });

        await Promise.resolve();
        expect(arrayBuffer).toHaveBeenCalledTimes(1);
    });

    it('deduplicates same host within 60s TTL and re-warms after TTL or for another host', () => {
        const fetchMock = vi.fn().mockResolvedValue({ arrayBuffer: () => Promise.resolve(new ArrayBuffer(1)) });
        globalThis.fetch = fetchMock as unknown as typeof fetch;

        const hostA1 = 'https://rr1---sn-a.googlevideo.com/videoplayback?id=1';
        const hostA2 = 'https://rr1---sn-a.googlevideo.com/videoplayback?id=2';
        const hostB = 'https://rr2---sn-b.googlevideo.com/videoplayback?id=3';

        expect(warmStreamConnection(hostA1, 10_000)).toBe(true);
        expect(warmStreamConnection(hostA2, 30_000)).toBe(false);
        expect(warmStreamConnection(hostB, 30_000)).toBe(true);
        expect(warmStreamConnection(hostA2, 70_000)).toBe(true);
        expect(fetchMock).toHaveBeenCalledTimes(3);
    });

    it('ignores non-googlevideo URLs and clears host entry on failure', async () => {
        const fetchMock = vi.fn().mockRejectedValue(new Error('DNS timeout'));
        globalThis.fetch = fetchMock as unknown as typeof fetch;

        expect(warmStreamConnection('file:///C:/music/track.mp3', 1_000)).toBe(false);
        expect(warmStreamConnection('https://cf-media.sndcdn.com/track.mp3', 1_000)).toBe(false);
        expect(fetchMock).not.toHaveBeenCalled();

        const ytUrl = 'https://rr3---sn-c.googlevideo.com/videoplayback?id=9';
        expect(warmStreamConnection(ytUrl, 1_000)).toBe(true);
        await new Promise(resolve => setTimeout(resolve, 0));
        expect(warmStreamConnection(ytUrl, 2_000)).toBe(true);
        expect(fetchMock).toHaveBeenCalledTimes(2);
    });
});
