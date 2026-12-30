import { streamCache, CacheEntry } from './cache';
import { getOverride, isOverrideGainMeasured, setOverride, updateOverrideGain, type LocalOverride } from './localOverrides';
import { createCallId } from './callId';
import { isHlsStreamUrl } from '../utils/hlsAudio';

/**
 * Карта активных запросов к Python. 
 * Позволяет избежать дублирования запросов для одного и того же видео (Request Collapsing).
 */
const pendingRequests = new Map<string, Promise<CacheEntry | null>>();

/**
 * Реестр SoundCloud-треков: id трека -> resolvable SC permalink URL.
 * Заполняется при создании SC-результатов поиска и перед воспроизведением.
 * По наличию id в реестре stream.ts понимает, что стрим надо тянуть через get_preview_url.
 */
const scRegistry = new Map<string, string>();

export function registerSoundCloudTrack(id: string, scUrl: string) {
    if (id && scUrl) scRegistry.set(id, scUrl);
}

/**
 * Реестр Yandex-треков: id трека -> yandexId. Прямая ссылка на mp3 живёт ~60с,
 * поэтому в отличие от SC/YT кэш стрима для Yandex почти всегда будет протухшим --
 * это ожидаемо, get_stream_url-эквивалент (yandex_stream_url) запрашивается заново.
 */
const yandexRegistry = new Map<string, string>();

/**
 * Гейн нормализации из Track.normalization (см. python: yandex_track_dict) -- Яндекс
 * отдаёт его прямо в метаданных трека, как loudnessDb у YouTube. Отдельная карта,
 * т.к. loudness живёт на объекте трека, а fetchYandexStream знает только id/yandexId.
 */
const yandexLoudnessRegistry = new Map<string, number>();

export function registerYandexTrack(id: string, yandexId: string, loudness?: number) {
    if (id && yandexId) yandexRegistry.set(id, yandexId);
    if (id && loudness != null) yandexLoudnessRegistry.set(id, loudness);
}

async function fetchYandexStream(id: string, yandexId: string): Promise<CacheEntry | null> {
    if (pendingRequests.has(id)) {
        return pendingRequests.get(id)!;
    }
    const callId = createCallId();
    const requestPromise = (async () => {
        try {
            const res = await (window as any).bridge.pyCall('yandex_stream_url', { yandexId, callId });
            if (res.status === 'ok' && res.url) {
                const expires = res.expires ?? (Math.floor(Date.now() / 1000) + 45);
                // Известный из метаданных гейн (см. registerYandexTrack) экономит ffmpeg-замер
                // и убирает гонку с истечением ссылки за ~60с; если его нет -- null, фронт
                // домеряет громкость сам через ensureLoudness, как для SC.
                const loudness = yandexLoudnessRegistry.get(id) ?? null;
                await streamCache.set(id, res.url, expires, loudness);
                console.log(`[stream] Yandex fetch: ${id} -> Done (loudness: ${loudness})`);
                return { url: res.url, expires, loudness };
            }
            console.warn(`[stream] Yandex fetch: ${id} -> Failed`, res);
        } catch (e) {
            console.error(`[stream] Yandex fetch: ${id} -> Error`, e);
        } finally {
            pendingRequests.delete(id);
        }
        return null;
    })();
    pendingRequests.set(id, requestPromise);
    return requestPromise;
}

/**
 * Резолв играбельного стрима SoundCloud через Python get_preview_url.
 * Кэшируется по id трека так же, как YouTube-стримы.
 */
async function fetchSoundCloudStream(id: string, scUrl: string): Promise<CacheEntry | null> {
    if (pendingRequests.has(id)) {
        return pendingRequests.get(id)!;
    }
    const callId = createCallId();
    const requestPromise = (async () => {
        try {
            const token = typeof localStorage !== 'undefined' ? (localStorage.getItem('sc-oauth-token') || '') : '';
            const res = await (window as any).bridge.pyCall('get_preview_url', {
                url: scUrl,
                token: token || undefined,
                callId,
            });
            if (res.status === 'ok' && res.streamUrl) {
                const expires = getExpirationFromUrl(res.streamUrl);
                const loudness = res.loudness ?? null;
                const isHls = Boolean(res.isHls) || isHlsStreamUrl(res.streamUrl);
                await streamCache.set(id, res.streamUrl, expires, loudness, undefined, undefined, isHls);
                console.log(`[stream] SoundCloud fetch: ${id} -> Done (hls: ${isHls}, loudness: ${loudness})`);
                return { url: res.streamUrl, expires, loudness, isHls };
            }
            console.warn(`[stream] SoundCloud fetch: ${id} -> Failed`, res);
        } catch (e) {
            console.error(`[stream] SoundCloud fetch: ${id} -> Error`, e);
        } finally {
            pendingRequests.delete(id);
        }
        return null;
    })();
    pendingRequests.set(id, requestPromise);
    return requestPromise;
}

const pendingLoudness = new Map<string, Promise<number | null>>();
// Запоминаем файлы, которые не удалось замерить (тишина/ошибка), чтобы не зацикливать ffmpeg в рамках сессии.
const failedLocalLoudness = new Set<string>();

async function toLocalOverrideEntry(override: LocalOverride): Promise<CacheEntry | null> {
    const fileExists = await (window as any).bridge.songFileExists(override.filename);
    if (!fileExists) return null;
    const fileUrl = await (window as any).bridge.getSongFileUrl(override.filename);
    return {
        url: fileUrl,
        expires: 9999999999,
        loudness: isOverrideGainMeasured(override) ? override.gainDb : null,
    };
}

export async function getLocalOverrideEntry(videoId: string): Promise<CacheEntry | null> {
    const override = await getOverride(videoId);
    if (!override) return null;
    return toLocalOverrideEntry(override);
}

/**
 * Домеряет громкость локального override-файла через analyze_file и тихо сохраняет результат
 * в IndexedDB + manifest без перезапуска воспроизведения.
 */
export async function ensureLocalLoudness(videoId: string): Promise<number | null> {
    const override = await getOverride(videoId);
    if (!override) return null;
    if (isOverrideGainMeasured(override)) return override.gainDb;

    const failKey = `${videoId}:${override.filename}`;
    if (failedLocalLoudness.has(failKey)) return null;

    // Ключ включает filename, чтобы замена локального файла не склеивалась со старым замером.
    const pendingKey = `local:${videoId}:${override.filename}`;
    if (pendingLoudness.has(pendingKey)) return pendingLoudness.get(pendingKey)!;

    const requestPromise = (async () => {
        try {
            const songsPath = await (window as any).bridge.getSongsPath();
            const res = await (window as any).bridge.pyCall('analyze_file', {
                filename: override.filename,
                songsPath,
            });
            if (
                res?.status === 'ok' &&
                typeof res.gainDb === 'number' &&
                Number.isFinite(res.gainDb) &&
                res.measured !== false
            ) {
                const updated = await updateOverrideGain(videoId, override.filename, res.gainDb);
                if (!updated) return null;
                console.log(`[stream] Local loudness measured: ${videoId} -> ${res.gainDb.toFixed(2)}dB`);
                return res.gainDb;
            }
            failedLocalLoudness.add(failKey);
            console.warn(`[stream] Local loudness measure failed: ${videoId}`, res);
        } catch (e) {
            failedLocalLoudness.add(failKey);
            console.error(`[stream] Local loudness measure error: ${videoId}`, e);
        } finally {
            pendingLoudness.delete(pendingKey);
        }
        return null;
    })();

    pendingLoudness.set(pendingKey, requestPromise);
    return requestPromise;
}

/**
 * Громкость для стримов, у которых источник её не отдал: SoundCloud (всегда) и редкие
 * YouTube-треки, для которых YouTube не отдал loudnessDb. Меряется в питоне через
 * ffmpeg loudnorm уже ПОСЛЕ старта воспроизведения, трек этого не ждёт. Кэш по id, без срока
 * годности -- переизмерять при каждом протухании ссылки незачем.
 */
export async function ensureLoudness(id: string, url: string): Promise<number | null> {
    await streamCache.init();
    const cached = await streamCache.getLoudness(id);
    if (cached !== null) return cached;
    if (pendingLoudness.has(id)) return pendingLoudness.get(id)!;

    const requestPromise = (async () => {
        try {
            const res = await (window as any).bridge.pyCall('measure_loudness', { url, callId: createCallId() });
            if (res.status === 'ok' && typeof res.loudness === 'number') {
                await streamCache.setLoudness(id, res.loudness);
                console.log(`[stream] Loudness measured: ${id} -> ${res.loudness.toFixed(2)}dB (peak ${res.truePeak})`);
                return res.loudness as number;
            }
            console.warn(`[stream] Loudness measure failed: ${id}`, res);
        } catch (e) {
            console.error(`[stream] Loudness measure error: ${id}`, e);
        } finally {
            pendingLoudness.delete(id);
        }
        return null;
    })();

    pendingLoudness.set(id, requestPromise);
    return requestPromise;
}

// Даем фоновому запросу короткую фору. Зависшая предзагрузка не должна удерживать Play.
const backgroundStreams = new Map<string, AbortController>();
const PREFETCH_JOIN_MS = 600;

async function takePrefetch(id: string, signal: AbortSignal) {
    const controller = backgroundStreams.get(id);
    const pending = pendingRequests.get(id);
    if (!controller || !pending) return null;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
        const ready = await Promise.race([
            pending,
            new Promise<null>(resolve => { timer = setTimeout(() => resolve(null), PREFETCH_JOIN_MS); }),
        ]);
        if (!ready && !signal.aborted && backgroundStreams.get(id) === controller) {
            controller.abort();
            backgroundStreams.delete(id);
        }
        return ready;
    } finally {
        clearTimeout(timer);
    }
}

let currentAbortController: AbortController | null = null;

/**
 * Таймер для дебаунса префетча при наведении мышкой.
 */
let prefetchTimeout: any = null;

/**
 * Извлекает UNIX-время истечения ссылки из URL.
 * YouTube: параметр expire.
 * SoundCloud (CloudFront): у playlist.m3u8 одновременно есть ?expires= (+2ч для сегментов)
 * и Policy AWS:EpochTime (~4.5 мин для самого плейлиста) -- берем минимум из доступных.
 */
export function getExpirationFromUrl(url: string): number {
    try {
        const urlObj = new URL(url);
        const candidates: number[] = [];

        const expire = urlObj.searchParams.get('expire')
            || urlObj.searchParams.get('expires')
            || urlObj.searchParams.get('exp');
        if (expire) {
            const parsedExpire = parseInt(expire, 10);
            if (Number.isFinite(parsedExpire) && parsedExpire > 0) {
                candidates.push(parsedExpire);
            }
        }

        const policy = urlObj.searchParams.get('Policy');
        if (policy) {
            try {
                const decoded = atob(policy.replace(/-/g, '+').replace(/_/g, '/'));
                const parsed = JSON.parse(decoded);
                const epochTime = parsed?.Statement?.[0]?.Condition?.DateLessThan?.['AWS:EpochTime'];
                if (typeof epochTime === 'number' && Number.isFinite(epochTime) && epochTime > 0) {
                    candidates.push(epochTime);
                }
            } catch {}
        }

        if (candidates.length > 0) {
            return Math.min(...candidates);
        }

        return Math.floor(Date.now() / 1000) + 600;
    } catch {
        return Math.floor(Date.now() / 1000) + 600;
    }
}

/**
 * Выполняет реальный вызов к Python-мосту с защитой от дублей и поддержкой отмены.
 */
async function fetchStreamFromPython(videoId: string, signal?: AbortSignal, expectedSec?: number, skipFast: boolean = false, retryRoute?: string): Promise<CacheEntry | null> {
    // SoundCloud/URL-shaped и Yandex id никогда не должны идти в YouTube get_stream_url
    if (videoId.includes('://') || videoId.startsWith('yandex:')) return null;

    const pendingKey = skipFast ? `${videoId}:fallback` : videoId;
    // Если запрос для этого видео уже идет — просто подписываемся на него
    if (pendingRequests.has(pendingKey)) {
        return pendingRequests.get(pendingKey)!;
    }

    const callId = createCallId();
    
    if (signal?.aborted) return null;
    console.log(`[stream] Python fetch: ${videoId}${skipFast ? ' (skipFast fallback)' : ''}`);
    const requestPromise = (async () => {
        try {
            const payload: Record<string, unknown> = { videoId, callId, expectedDuration: expectedSec };
            if (skipFast) payload.skipFast = true;
            if (retryRoute) payload.retryRoute = retryRoute;
            const res = await (window as any).bridge.pyCall('get_stream_url', payload);
            if (signal?.aborted) return null;
            if (res.status === 'ok' && res.url) {
                const expires = getExpirationFromUrl(res.url);
                const loudness = res.loudness ?? null;
                const watchtimeUrl = res.watchtimeUrl as string | undefined;
                const playbackUrl = res.playbackUrl as string | undefined;
                await streamCache.set(videoId, res.url, expires, loudness, watchtimeUrl, playbackUrl);
                console.log(`[stream] Python fetch: ${videoId} -> Done (loudness: ${loudness})`);
                return { url: res.url, expires, loudness, watchtimeUrl, playbackUrl };
            } else {
                if (res.message !== 'Cancelled by client') {
                    console.warn(`[stream] Python fetch: ${videoId} -> Failed`, res);
                }
            }
        } catch (e) {
            if (!signal?.aborted) console.error(`[stream] Python fetch: ${videoId} -> Error`, e);
        }
        return null;
    })();

    const release = () => {
        if (pendingRequests.get(pendingKey) === requestPromise) pendingRequests.delete(pendingKey);
    };
    const cancel = () => {
        release();
        (window as any).bridge.pyCancel(callId);
    };
    pendingRequests.set(pendingKey, requestPromise);
    signal?.addEventListener('abort', cancel, { once: true });
    void requestPromise.then(() => {
        signal?.removeEventListener('abort', cancel);
        release();
    });
    return requestPromise;
}

/**
 * Прямой запрос URL. Сначала база, потом Python.
 * Применяется при нажатии кнопки Play.
 */
export async function getStreamUrl(videoId: string, forceBypassCache: boolean = false, expectedSec?: number): Promise<CacheEntry | null> {
    await streamCache.init();

    // Приоритет 1: локальный файл проверяем первым делом
    const override = await getOverride(videoId);
    if (override) {
        const localEntry = await toLocalOverrideEntry(override);
        if (localEntry) {
            console.log(`[stream] SOURCE: local (${videoId}): ${override.filename}`);
            return localEntry;
        }
        console.warn(`[stream] Local file missing for ${videoId}, falling back to stream`);
        if (override.sourceType !== 'local' && override.sourceType !== 'youtube' && override.sourceUrl) {
            (async () => {
                try {
                    const songsPath = await (window as any).bridge.getSongsPath();
                    const scToken = override.sourceUrl.includes('soundcloud.com') && typeof localStorage !== 'undefined' && typeof localStorage.getItem === 'function'
                        ? (localStorage.getItem('sc-oauth-token') || '')
                        : '';
                    const res = await (window as any).bridge.pyCall('download_track', {
                        url: override.sourceUrl,
                        videoId: override.videoId,
                        songsPath,
                        token: scToken || undefined,
                        callId: createCallId(),
                    });
                    if (res.status === 'ok') {
                        const hasFiniteGain = typeof res.gainDb === 'number' && Number.isFinite(res.gainDb);
                        const explicitMeasured = typeof res.gainMeasured === 'boolean'
                            ? res.gainMeasured
                            : (typeof res.measured === 'boolean' ? res.measured : undefined);
                        const gainMeasured = hasFiniteGain
                            ? (explicitMeasured ?? res.gainDb !== 0)
                            : undefined;
                        await setOverride({
                            ...override,
                            filename: res.filename,
                            ...(hasFiniteGain ? { gainDb: res.gainDb, gainMeasured } : {}),
                        });
                        console.log(`[stream] Re-downloaded missing file for ${videoId}`);
                    }
                } catch (e) {
                    console.warn(`[stream] Re-download failed for ${videoId}:`, e);
                }
            })();
        }
    }

    // Приоритет 2: Yandex Music (прямая ссылка живёт ~60с -- кэш почти всегда мимо,
    // но проверяем на случай мгновенного повторного вызова в пределах этого окна).
    const yandexId = yandexRegistry.get(videoId) ?? (videoId.startsWith('yandex:') ? videoId.slice(7) : undefined);
    if (yandexId) {
        if (!forceBypassCache) {
            const cached = await streamCache.get(videoId);
            if (cached) {
                console.log(`[stream] SOURCE: yandex-cache (${videoId})`);
                return cached;
            }
        } else {
            await streamCache.delete(videoId);
        }
        console.log(`[stream] SOURCE: yandex-stream (${videoId})`);
        return fetchYandexStream(videoId, yandexId);
    }

    // Приоритет 3: SoundCloud
    const scUrl = scRegistry.get(videoId);
    if (scUrl) {
        if (!forceBypassCache) {
            const cached = await streamCache.get(videoId);
            if (cached) {
                console.log(`[stream] SOURCE: soundcloud-cache (${videoId})`);
                return cached;
            }
        } else {
            await streamCache.delete(videoId);
        }
        console.log(`[stream] SOURCE: soundcloud-stream (${videoId}): ${scUrl}`);
        return fetchSoundCloudStream(videoId, scUrl);
    }

    if (forceBypassCache) {
        backgroundStreams.get(videoId)?.abort();
        backgroundStreams.delete(videoId);
    }
    const cached = await streamCache.get(videoId);
    let retryRoute: string | undefined;
    if (!forceBypassCache && cached) {
        console.log(`[stream] SOURCE: youtube-cache (${videoId})`);
        return cached;
    }
    if (forceBypassCache) {
        if (cached) {
            try {
                const url = new URL(cached.url);
                if (url.hostname.endsWith('.googlevideo.com') && url.searchParams.get('c') === 'VISIONOS') {
                    retryRoute = 'visionos';
                }
            } catch { /* Поврежденную запись все равно удаляем. */ }
        }
        console.log(`[stream] Bypassing cache and clearing entry for ${videoId}`);
        if (cached) await streamCache.delete(videoId, cached.url);
    }

    // ОТМЕНА ПРЕДЫДУЩЕГО ЗАПРОСА
    if (currentAbortController) {
        currentAbortController.abort();
    }
    const controller = new AbortController();
    currentAbortController = controller;
    if (!forceBypassCache && backgroundStreams.has(videoId)) {
        const ready = await takePrefetch(videoId, controller.signal);
        if (controller.signal.aborted) return null;
        if (ready) return ready;
    }

    console.log(`[stream] SOURCE: youtube-fetch (${videoId})`);
    // У общего IPC таймаут пять минут. Для Play ограничиваем и первое обращение, и повтор.
    const timeout = setTimeout(() => controller.abort(), forceBypassCache ? 15000 : 8000);
    try {
        const entry = await fetchStreamFromPython(videoId, controller.signal, expectedSec, forceBypassCache, retryRoute);
        if (entry) console.log(`[stream] SOURCE: youtube-stream (${videoId})`);
        return entry;
    } finally {
        clearTimeout(timeout);
        if (currentAbortController === controller) currentAbortController = null;
    }
}

const WARM_HOST_TTL_MS = 60_000;
const warmedHosts = new Map<string, number>();

/**
 * Заранее открывает DNS + TCP + TLS к CDN-хосту googlevideo.com крошечным запросом (1 байт).
 * <audio> на ПК работает с crossOrigin="anonymous", поэтому credentials: 'omit' кладет сокет
 * ровно в тот же пул соединений Chromium; arrayBuffer() корректно возвращает сокет в keep-alive.
 */
export function warmStreamConnection(url: string, nowMs = Date.now()): boolean {
    if (!url || typeof fetch !== 'function') return false;
    let parsed: URL;
    try {
        parsed = new URL(url);
    } catch {
        return false;
    }
    if ((parsed.protocol !== 'https:' && parsed.protocol !== 'http:') || !parsed.hostname.endsWith('.googlevideo.com')) {
        return false;
    }

    const host = parsed.hostname.toLowerCase();
    const lastWarm = warmedHosts.get(host);
    if (lastWarm !== undefined && nowMs - lastWarm < WARM_HOST_TTL_MS) {
        return false;
    }
    warmedHosts.set(host, nowMs);

    const warmUrl = parsed.searchParams.has('range')
        ? url
        : `${url}${url.includes('?') ? '&' : '?'}range=0-0`;

    void fetch(warmUrl, { mode: 'cors', credentials: 'omit' })
        .then(res => res.arrayBuffer())
        .catch(() => {
            // При сбое даем следующему префетчу повторить прогрев без ожидания TTL.
            if (warmedHosts.get(host) === nowMs) warmedHosts.delete(host);
        });
    return true;
}

export function resetWarmedHostsForTests() {
    warmedHosts.clear();
}

/**
 * Мгновенный префетч. Используется плеером для подгрузки очереди.
 */
export async function prefetchStreamUrl(videoId: string, expectedSec?: number) {
    // Локальный override проверяем до реестров SC/Yandex, чтобы не префетчить лишние удаленные стримы.
    const override = await getOverride(videoId);
    if (override) return;

    await streamCache.init();

    // Yandex-ссылка живет ~60с, префетч заранее почти гарантированно протухнет
    // к моменту реального воспроизведения, поэтому просто ждем getStreamUrl() при play.
    if (yandexRegistry.has(videoId) || videoId.startsWith('yandex:')) return;

    const scUrlPrefetch = scRegistry.get(videoId);
    if (scUrlPrefetch) {
        // SoundCloud playlist.m3u8 живет ~4.5 мин по CloudFront Policy, порог свежести 60с.
        const isFreshSc = await streamCache.isFresh(videoId, 60);
        if (!isFreshSc && !pendingRequests.has(videoId)) {
            await fetchSoundCloudStream(videoId, scUrlPrefetch);
        }
        return;
    }

    const isFresh = await streamCache.isFresh(videoId);
    if (isFresh) {
        const cached = await streamCache.get(videoId);
        if (cached?.url) warmStreamConnection(cached.url);
        return;
    }

    if (pendingRequests.has(videoId) || pendingRequests.has(`${videoId}:fallback`)) {
        return;
    }

    console.log(`[stream] Prefetch started: ${videoId}`);
    const controller = new AbortController();
    backgroundStreams.set(videoId, controller);
    try {
        const entry = await fetchStreamFromPython(videoId, controller.signal, expectedSec);
        if (entry) {
            warmStreamConnection(entry.url);
            console.log(`[stream] Prefetch finished successfully: ${videoId}`);
        }
    } finally {
        if (backgroundStreams.get(videoId) === controller) backgroundStreams.delete(videoId);
    }
}

/**
 * Дебаунс-запрос префетча. Специально для ховера на карточки (150мс).
 */
export function requestPrefetch(videoId: string) {
    if (prefetchTimeout) clearTimeout(prefetchTimeout);

    prefetchTimeout = setTimeout(async () => {
        const override = await getOverride(videoId);
        if (!override) prefetchStreamUrl(videoId);
    }, 150);
}

/**
 * Полная отмена текущего дебаунс-запроса (при MouseLeave).
 */
export function cancelPrefetchRequest() {
    if (prefetchTimeout) {
        clearTimeout(prefetchTimeout);
        prefetchTimeout = null;
    }
}
