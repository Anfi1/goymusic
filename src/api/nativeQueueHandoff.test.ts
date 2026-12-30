import { describe, expect, it } from 'vitest';
import { projectNativeQueue, validateNativeQueue } from './nativeQueueHandoff';
import type { YTMTrack } from './yt';

const row = (id: string, title = 'Title'): YTMTrack => ({
    id, title, artists: ['Artist'], album: 'Album', duration: '3:07', thumbUrl: '',
});
const first = row('ythandoff01', 'First');
const duplicate = row('ythandoff01', 'Duplicate');
const next = row('ythandoff02', 'Next');
const state = {
    queue: [duplicate, first, next],
    currentTrack: duplicate,
    queueIndex: 0,
    originalQueue: [first, next, duplicate],
    repeat: 'one' as const,
    autoplay: false,
    sourceId: 'VLPLFixture',
};

describe('Native queue handoff', () => {
    it('preserves duplicate occurrences, selection and the original shuffle order', () => {
        const snapshot = projectNativeQueue(state);
        expect(snapshot).toMatchObject({
            current: 1, original_order: [2, 3, 1], next_id: 4, repeat: 'one', autoplay: false, source_id: 'VLPLFixture',
        });
        expect(snapshot?.entries.map(entry => entry.track.title)).toEqual(['Duplicate', 'First', 'Next']);
        expect(projectNativeQueue({ ...state, originalQueue: state.originalQueue.map(track => ({ ...track })) }))
            .toEqual(snapshot);
        expect(validateNativeQueue(snapshot)).toEqual(snapshot);
    });

    it('exports public provider IDs and removes temporary playback and metadata links', () => {
        const privateStream = row('https://media.example.test/private?token=fixture');
        const cloud: YTMTrack = {
            ...row('https://soundcloud.com/artist/track?secret_token=fixture', 'Title https://media.example.test/private?token=fixture'),
            source: 'soundcloud',
            scUrl: 'https://soundcloud.com/artist/track?secret_token=fixture',
            artistIds: ['https://soundcloud.com/artist?token=fixture'],
            thumbUrl: 'https://i1.sndcdn.com/artworks-public.jpg?signature=fixture',
        };
        const yandex: YTMTrack = { ...row('ythandoff02'), source: 'yandex', yandexId: '123' };
        const snapshot = projectNativeQueue({
            ...state, queue: [privateStream, cloud, yandex], queueIndex: 1, originalQueue: [yandex, privateStream, cloud],
            sourceId: 'https://soundcloud.com/artist/sets/collection?token=fixture',
        });
        expect(snapshot?.current).toBe(1);
        expect(snapshot?.original_order).toEqual([2, 1]);
        expect(snapshot?.entries.map(entry => entry.track)).toMatchObject([
            { id: 'https://soundcloud.com/artist/track', title: 'Title', artist_id: 'https://soundcloud.com/artist', local: null },
            { id: 'yandex:123', local: null },
        ]);
        expect(snapshot?.source_id).toBe('https://soundcloud.com/artist/sets/collection');
        const json = JSON.stringify(snapshot);
        for (const secret of ['token', 'fixture', 'media.example.test', 'signature', 'artwork']) {
            expect(json).not.toContain(secret);
        }
        expect(projectNativeQueue({ ...state, queue: [privateStream] })).toBeUndefined();
    });

    it('rejects invalid IPC topology and removes fields outside the queue format', () => {
        const snapshot = projectNativeQueue(state)!;
        const altered = { ...snapshot, token: 'fixture', entries: snapshot.entries.map(entry => ({
            ...entry, token: 'fixture', track: { ...entry.track, streamUrl: 'https://media.example.test/secret' },
        })) };
        expect(validateNativeQueue(altered)).toEqual(snapshot);
        expect(validateNativeQueue({ ...snapshot, current: 4 })).toBeUndefined();
        expect(validateNativeQueue({ ...snapshot, original_order: [1, 1, 2] })).toBeUndefined();
        altered.entries[0] = { ...altered.entries[0], track: {
            ...altered.entries[0].track, local: 'C:/Music/preview.wav' as unknown as null,
        } };
        expect(validateNativeQueue(altered)).toBeUndefined();
    });

    it('keeps the complete live queue beyond the Electron localStorage cap', () => {
        const queue = Array.from({ length: 6000 }, (_, index) => row(String(index).padStart(11, '0')));
        const snapshot = projectNativeQueue({
            ...state, queue, queueIndex: 5999, currentTrack: queue[5999], originalQueue: [...queue].reverse(),
        })!;
        expect(snapshot.entries).toHaveLength(6000);
        expect(snapshot.current).toBe(6000);
        expect(snapshot.original_order?.[0]).toBe(6000);
        expect(validateNativeQueue(snapshot)?.entries).toHaveLength(6000);
    });
});
