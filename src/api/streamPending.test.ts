import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { streamCache } from './cache';
import { getStreamUrl, prefetchStreamUrl } from './stream';

vi.mock('./cache', () => ({ streamCache: {
    init: async () => {}, get: vi.fn(), isFresh: async () => false, delete: vi.fn(), set: vi.fn(),
} }));
vi.mock('./localOverrides', () => ({ getOverride: async () => null }));

const id = 'testaudioA1';
const pyCall = vi.fn();
const pyCancel = vi.fn();
const good = { status: 'ok', url: 'https://audio.invalid/ready' };

beforeEach(() => {
    vi.resetAllMocks();
    vi.useFakeTimers();
    vi.stubGlobal('window', { bridge: { pyCall, pyCancel } });
});
afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
});

it('reuses quick prefetch on play', async () => {
    pyCall.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve(good), 100)));
    const prefetch = prefetchStreamUrl(id);
    await vi.advanceTimersByTimeAsync(1);
    const play = getStreamUrl(id);
    await vi.advanceTimersByTimeAsync(150);
    expect((await play)?.url).toBe(good.url);
    await prefetch;
    expect(pyCall).toHaveBeenCalledTimes(1);
});

it('starts a fresh request on play when prefetch stalls and ignores the late result', async () => {
    pyCall.mockImplementationOnce(() => new Promise(resolve => setTimeout(
        () => resolve({ status: 'ok', url: 'https://audio.invalid/old' }), 38000,
    ))).mockResolvedValueOnce(good);
    const prefetch = prefetchStreamUrl(id);
    await vi.advanceTimersByTimeAsync(1);
    const play = getStreamUrl(id, false, 185);
    await vi.advanceTimersByTimeAsync(650);
    expect(pyCall).toHaveBeenCalledTimes(2);
    expect(pyCancel).toHaveBeenCalledWith(pyCall.mock.calls[0][1].callId);
    expect(pyCall.mock.calls[1][1].expectedDuration).toBe(185);
    expect((await play)?.url).toBe(good.url);
    await vi.advanceTimersByTimeAsync(38000);
    await prefetch;
    expect(streamCache.set).toHaveBeenCalledTimes(1);
    expect(vi.mocked(streamCache.set).mock.calls[0][1]).toBe(good.url);
});

it('reports only the rejected route on retry, never the full URL', async () => {
    vi.mocked(streamCache.get).mockResolvedValueOnce({
        url: 'https://test.googlevideo.com/videoplayback?c=VISIONOS&itag=251', expires: 9999999999,
    });
    pyCall.mockResolvedValueOnce(good);
    await getStreamUrl(id, true);
    expect(pyCall.mock.calls[0][1]).toEqual({
        videoId: id, callId: expect.any(String), skipFast: true, retryRoute: 'visionos', expectedDuration: undefined,
    });
});

it.each([true, false])('detaches a stale pending request on a new play, retry=%s', async retry => {
    let finish!: (value: typeof good) => void;
    pyCall.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; })).mockResolvedValueOnce(good);
    const stale = retry ? prefetchStreamUrl(id) : getStreamUrl(id);
    await vi.advanceTimersByTimeAsync(1);
    const play = getStreamUrl(id, retry);
    await vi.advanceTimersByTimeAsync(1);
    expect(pyCall).toHaveBeenCalledTimes(2);
    expect(pyCancel).toHaveBeenCalledWith(pyCall.mock.calls[0][1].callId);
    finish({ status: 'ok', url: 'https://audio.invalid/rejected' });
    await stale;
    expect((await play)?.url).toBe(good.url);
    expect(streamCache.set).toHaveBeenCalledTimes(1);
});

it('cancels a stalled foreground IPC call before the general five-minute timeout', async () => {
    pyCall.mockImplementationOnce(() => new Promise((_, reject) => {
        pyCancel.mockImplementationOnce(() => reject(new Error('Cancelled by client')));
    }));
    const play = getStreamUrl(id);
    await vi.advanceTimersByTimeAsync(8001);
    expect(pyCancel).toHaveBeenCalledWith(pyCall.mock.calls[0][1].callId);
    expect(await play).toBeNull();
});
