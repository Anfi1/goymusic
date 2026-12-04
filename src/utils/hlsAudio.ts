import Hls from 'hls.js';

export interface AttachAudioOptions {
    isHls?: boolean;
    startTime?: number;
    load?: boolean;
    loadTimeoutMs?: number;
    onFatalError?: (detail: string) => void;
}

const NON_RETRYABLE_HTTP_CODES = new Set([401, 403, 404, 410]);
const DEFAULT_HLS_LOAD_TIMEOUT_MS = 15000;

const hlsByAudio = new WeakMap<HTMLAudioElement, Hls>();
const cleanupByAudio = new WeakMap<HTMLAudioElement, () => void>();
const logicalSrcByAudio = new WeakMap<HTMLAudioElement, string>();

/**
 * Определяет, является ли HTTP-код ошибки HLS фатальным без смысла в повторе
 * того же подписанного URL (протухший CloudFront Policy, удаленный трек и т.п.).
 */
export function isNonRetryableHlsHttpCode(code: number | undefined): boolean {
    return typeof code === 'number' && NON_RETRYABLE_HTTP_CODES.has(code);
}

/**
 * Определяет, требуется ли для URL воспроизведение через HLS (m3u8).
 */
export function isHlsStreamUrl(url: string, isHls?: boolean): boolean {
    if (!url) return false;
    if (url.startsWith('file:///') || url.startsWith('blob:')) return false;
    if (isHls) return true;
    try {
        const pathname = new URL(url).pathname.toLowerCase();
        if (pathname.endsWith('.m3u8') || pathname.includes('.m3u8')) return true;
    } catch {
        // Относительный или нестандартный URL проверяем подстрокой ниже.
    }
    return /\.m3u8(?:$|[?#])/i.test(url);
}

/**
 * Возвращает исходный URL стрима (до подмены на blob: от MediaSource / hls.js),
 * чтобы проверки срока действия подписанной ссылки работали и для HLS.
 */
export function getLogicalAudioSrc(audio: HTMLAudioElement): string {
    return logicalSrcByAudio.get(audio) || audio.src || '';
}

export function hasAudioSource(audio: HTMLAudioElement): boolean {
    return Boolean(logicalSrcByAudio.get(audio) || audio.src);
}

function destroyHls(audio: HTMLAudioElement): void {
    const cleanup = cleanupByAudio.get(audio);
    if (cleanup) {
        cleanupByAudio.delete(audio);
        cleanup();
    }
    const existing = hlsByAudio.get(audio);
    if (existing) {
        hlsByAudio.delete(audio);
        try {
            existing.destroy();
        } catch {
            // Игнорируем повторное уничтожение при гонке событий.
        }
    }
}

/**
 * Полностью отвязывает источник (и экземпляр Hls, если был) от HTMLAudioElement.
 */
export function detachAudioSource(audio: HTMLAudioElement): void {
    destroyHls(audio);
    logicalSrcByAudio.delete(audio);
    audio.pause();
    audio.removeAttribute('src');
    audio.load();
}

/**
 * Привязывает progressive HTTP / file:// или HLS m3u8 поток к HTMLAudioElement.
 * Работает поверх того же элемента, поэтому Web Audio API (EQ, нормализация,
 * анализатор) сохраняется без пересборки аудио-графа.
 */
export function attachAudioSource(
    audio: HTMLAudioElement,
    url: string,
    opts?: AttachAudioOptions,
): void {
    destroyHls(audio);
    logicalSrcByAudio.set(audio, url);

    const wantsHls = isHlsStreamUrl(url, opts?.isHls);
    const canUseHlsJs = wantsHls && typeof window !== 'undefined' && Hls.isSupported();

    if (canUseHlsJs) {
        // enableWorker: false исключает проблемы с Blob Worker под file:// в packaged Electron,
        // а fMP4 AAC (SoundCloud) почти не требует CPU на главном потоке.
        const startPosition = opts?.startTime && opts.startTime > 0 ? opts.startTime : -1;
        const hls = new Hls({
            enableWorker: false,
            startPosition,
            maxBufferLength: 30,
            maxMaxBufferLength: 60,
        });

        let manifestParsed = false;
        let networkRecoveries = 0;
        let mediaRecoveries = 0;
        let loadTimer: ReturnType<typeof setTimeout> | null = null;

        const clearLoadWatchdog = () => {
            if (loadTimer !== null) {
                clearTimeout(loadTimer);
                loadTimer = null;
            }
            audio.removeEventListener('canplay', clearLoadWatchdog);
            audio.removeEventListener('loadeddata', clearLoadWatchdog);
        };

        const failFast = (detail: string) => {
            if (hlsByAudio.get(audio) !== hls) return;
            console.error(`[hls] Fatal error: ${detail} url=${url}`);
            destroyHls(audio);
            opts?.onFatalError?.(detail);
        };

        audio.addEventListener('canplay', clearLoadWatchdog);
        audio.addEventListener('loadeddata', clearLoadWatchdog);
        const timeoutMs = opts?.loadTimeoutMs ?? DEFAULT_HLS_LOAD_TIMEOUT_MS;
        if (timeoutMs > 0) {
            loadTimer = setTimeout(() => {
                failFast(`loadTimeout:${timeoutMs}ms`);
            }, timeoutMs);
        }
        cleanupByAudio.set(audio, clearLoadWatchdog);

        hls.on(Hls.Events.MANIFEST_PARSED, () => {
            manifestParsed = true;
        });

        hls.on(Hls.Events.ERROR, (_event, data) => {
            if (hlsByAudio.get(audio) !== hls) return;

            // Протухший подписанный URL (401/403/404/410) не оживет от ретраев того же m3u8:
            // сразу отдаем ошибку в player.ts, чтобы тот переполучил свежую ссылку без кэша.
            const httpCode = data.response?.code;
            if (isNonRetryableHlsHttpCode(httpCode)) {
                failFast(`${data.type}:${data.details}:HTTP_${httpCode}`);
                return;
            }

            if (!data.fatal) return;

            // startLoad() до MANIFEST_PARSED является no-op в hls.js и вешает плеер навсегда:
            // восстанавливаемся только если манифест уже распарсен (сетевой сбой сегмента).
            if (manifestParsed && data.type === Hls.ErrorTypes.NETWORK_ERROR && networkRecoveries < 1) {
                networkRecoveries++;
                hls.startLoad();
                return;
            }
            if (manifestParsed && data.type === Hls.ErrorTypes.MEDIA_ERROR && mediaRecoveries < 1) {
                mediaRecoveries++;
                hls.recoverMediaError();
                return;
            }

            failFast(`${data.type}:${data.details}`);
        });

        hlsByAudio.set(audio, hls);
        hls.on(Hls.Events.MEDIA_ATTACHED, () => {
            if (hlsByAudio.get(audio) === hls) {
                hls.loadSource(url);
            }
        });
        hls.attachMedia(audio);
        return;
    }

    audio.src = url;
    if (opts?.load) {
        audio.load();
    }
}
