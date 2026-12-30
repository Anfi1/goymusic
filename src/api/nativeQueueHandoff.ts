import type { YTMTrack } from './yt';
import { isYoutubeVideoId } from './source';

type Repeat = 'off' | 'all' | 'one';
type ScKind = 'track' | 'artist' | 'collection';

interface NativeTrack {
    id: string;
    title: string;
    artist: string;
    local: null;
    duration?: string;
    artwork?: string;
    album?: string;
    artist_id?: string;
    album_id?: string;
}

export interface NativeQueueSnapshot {
    entries: { id: number; track: NativeTrack }[];
    current: number | null;
    original_order: number[] | null;
    next_id: number;
    repeat: Repeat;
    autoplay: boolean;
    source_id?: string;
}

interface PlayerQueue {
    queue: readonly YTMTrack[];
    queueIndex: number;
    currentTrack: YTMTrack | null;
    originalQueue: readonly YTMTrack[] | null;
    repeat: Repeat;
    autoplay: boolean;
    sourceId: string | null;
}

const publicArt = new Map([
    ['i.ytimg.com', /^\/vi(?:_webp)?\//],
    ['i9.ytimg.com', /^\/vi(?:_webp)?\//],
    ...['lh3.googleusercontent.com', 'lh4.googleusercontent.com', 'lh5.googleusercontent.com',
        'lh6.googleusercontent.com', 'yt3.googleusercontent.com', 'yt3.ggpht.com'].map(
        host => [host, /^\/.+/] as const),
    ...['avatars.yandex.net', 'avatars.mds.yandex.net'].map(host => [host, /^\/get-/] as const),
    ...['i1.sndcdn.com', 'i2.sndcdn.com', 'i3.sndcdn.com', 'i4.sndcdn.com'].map(
        host => [host, /^\/(?:artworks|avatars)-/] as const),
]);

const scHosts = new Set(['soundcloud.com', 'www.soundcloud.com', 'm.soundcloud.com']);
const scReservedArtist = new Set(['discover', 'search', 'you', 'stations', 'charts', 'pages', 'terms', 'privacy']);
const scReservedTrack = new Set(['tracks', 'albums', 'sets', 'reposts', 'likes']);

function publicHttps(value: unknown): URL | undefined {
    if (typeof value !== 'string' || value.length > 2048 || /[\s\\]/u.test(value)) return;
    try {
        const url = new URL(value);
        if (url.protocol === 'https:' && !url.username && !url.password && !url.port) return url;
    } catch { return; }
}

function soundCloudId(value: unknown, kind: ScKind): string | undefined {
    const url = publicHttps(value);
    if (!url || !scHosts.has(url.hostname)) return;
    const parts = url.pathname.replace(/\/$/, '').slice(1).split('/');
    if (!parts.every(part => /^[a-z\d_-]+$/i.test(part)) || scReservedArtist.has(parts[0])) return;
    if ((kind === 'track' && parts.length === 2 && !scReservedTrack.has(parts[1]))
        || (kind === 'artist' && parts.length === 1)
        || (kind === 'collection' && parts.length === 3 && parts[1] === 'sets')) {
        return 'https://soundcloud.com/' + parts.join('/');
    }
}

function nativeId(value: unknown): string | undefined {
    if (isYoutubeVideoId(value)) return value;
    if (typeof value === 'string' && /^yandex:[1-9][0-9]{0,19}$/.test(value)) return value;
    return soundCloudId(value, 'track');
}

function entityId(value: unknown, kind: 'artist' | 'collection'): string | undefined {
    if (typeof value === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(value)) return value;
    return soundCloudId(value, kind);
}

function text(value: unknown): string {
    if (typeof value !== 'string') return '';
    return value.replace(/\b(?:https?|file|blob|data):\S+/giu, '')
        .replace(/[\u0000-\u001f\u007f-\u009f]/g, ' ')
        .trim().slice(0, 512).toWellFormed();
}

function track(value: Record<string, unknown>): NativeTrack | undefined {
    const id = nativeId(value.id);
    if (!id) return;
    const artwork = publicHttps(value.artwork);
    return {
        id,
        title: text(value.title),
        artist: text(value.artist),
        local: null,
        duration: typeof value.duration === 'string' && /^\d{1,8}(?::[0-5]\d){1,2}$/.test(value.duration)
            ? value.duration : undefined,
        artwork: artwork && !artwork.search && !artwork.hash && publicArt.get(artwork.hostname)?.test(artwork.pathname)
            ? artwork.origin + artwork.pathname : undefined,
        album: text(value.album) || undefined,
        artist_id: entityId(value.artist_id, 'artist'),
        album_id: entityId(value.album_id, 'collection'),
    };
}

function projectTrack(row: YTMTrack): NativeTrack | undefined {
    if (!row || typeof row !== 'object') return;
    const id = row.source === 'soundcloud'
        ? soundCloudId(row.scUrl, 'track') ?? soundCloudId(row.id, 'track')
        : row.source === 'yandex' && typeof row.yandexId === 'string' ? 'yandex:' + row.yandexId : row.id;
    return track({
        id,
        title: row.title,
        artist: Array.isArray(row.artists) ? row.artists.slice(0, 16).map(text).filter(Boolean).join(', ') : '',
        duration: row.duration,
        artwork: row.thumbUrl,
        album: row.album,
        artist_id: row.source === 'yandex' ? undefined : row.artistIds?.[0],
        album_id: row.source === 'yandex' ? undefined : row.albumId,
    });
}

function occurrenceOrder(
    original: readonly YTMTrack[],
    entries: NativeQueueSnapshot['entries'],
    occurrences: ReadonlyMap<YTMTrack, number[]>,
): number[] {
    const byMetadata = new Map<string, number[]>();
    const byId = new Map<string, number[]>();
    function push(map: Map<string, number[]>, key: string, id: number) {
        const rows = map.get(key);
        if (rows) rows.push(id);
        else map.set(key, [id]);
    }
    const used = new Set<number>();
    function take(ids: number[] | undefined): number | undefined {
        while (ids?.length) {
            const id = ids.pop()!;
            if (!used.has(id)) {
                used.add(id);
                return id;
            }
        }
    }
    const order = original.map(row => take(occurrences.get(row)));
    // После перезапуска Electron объекты очереди самостоятельны, тогда сопоставляем метаданные и вхождения ID.
    if (order.some(id => id === undefined)) {
        for (let index = entries.length - 1; index >= 0; index--) {
            const { id, track } = entries[index];
            if (used.has(id)) continue;
            push(byMetadata, JSON.stringify(track), id);
            push(byId, track.id, id);
        }
        original.forEach((row, index) => {
            if (order[index] !== undefined) return;
            const candidate = projectTrack(row);
            if (candidate) order[index] = take(byMetadata.get(JSON.stringify(candidate))) ?? take(byId.get(candidate.id));
        });
    }
    return [...order.filter((id): id is number => id !== undefined), ...entries.map(entry => entry.id).filter(id => !used.has(id))];
}

export function projectNativeQueue(state: PlayerQueue): NativeQueueSnapshot | undefined {
    const entries: NativeQueueSnapshot['entries'] = [];
    const occurrences = new Map<YTMTrack, number[]>();
    let current: number | null = null;
    state.queue.forEach((row, index) => {
        const track = projectTrack(row);
        if (!track) return;
        const id = entries.length + 1;
        entries.push({ id, track });
        if (index === state.queueIndex) current = id;
        if (state.originalQueue) {
            const repeats = occurrences.get(row);
            if (repeats) repeats.push(id);
            else occurrences.set(row, [id]);
        }
    });
    if (entries.length === 0) return;
    if (current === null && state.currentTrack && (state.queueIndex < 0 || state.queueIndex >= state.queue.length)) {
        const id = projectTrack(state.currentTrack)?.id;
        const matches = entries.filter(entry => entry.track.id === id);
        if (matches.length === 1) current = matches[0].id;
    }
    for (const repeat of occurrences.values()) repeat.reverse();
    return {
        entries,
        current,
        original_order: state.originalQueue ? occurrenceOrder(state.originalQueue, entries, occurrences) : null,
        next_id: entries.length + 1,
        repeat: state.repeat,
        autoplay: state.autoplay,
        source_id: entityId(state.sourceId, 'collection') ?? soundCloudId(state.sourceId, 'artist'),
    };
}

function record(value: unknown): value is Record<string, unknown> {
    return !!value && typeof value === 'object' && !Array.isArray(value);
}

export function validateNativeQueue(value: unknown): NativeQueueSnapshot | undefined {
    if (!record(value) || !Array.isArray(value.entries) || value.entries.length === 0
        || value.entries.length > 100_000
        || typeof value.autoplay !== 'boolean'
        || !['off', 'all', 'one'].includes(value.repeat as Repeat)) return;
    const count = value.entries.length;
    const isEntry = (id: unknown): id is number => typeof id === 'number' && Number.isInteger(id) && id > 0 && id <= count;
    if (value.current !== null && !isEntry(value.current)) return;
    if (value.original_order !== null && (!Array.isArray(value.original_order)
        || value.original_order.length !== count || !value.original_order.every(isEntry)
        || new Set(value.original_order).size !== count)) return;
    const entries: NativeQueueSnapshot['entries'] = [];
    for (const [index, row] of value.entries.entries()) {
        if (!record(row) || row.id !== index + 1 || !record(row.track) || row.track.local !== null) return;
        const normalized = track(row.track);
        if (!normalized) return;
        entries.push({ id: index + 1, track: normalized });
    }
    return {
        entries,
        current: value.current,
        original_order: value.original_order,
        next_id: count + 1,
        repeat: value.repeat as Repeat,
        autoplay: value.autoplay,
        source_id: entityId(value.source_id, 'collection') ?? soundCloudId(value.source_id, 'artist'),
    };
}
