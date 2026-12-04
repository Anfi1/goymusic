import Hls from 'hls.js';

export interface AttachAudioOptions {
    isHls?: boolean;
    startTime?: number;
    load?: boolean;
    onFatalError?: (detail: string) => void;
}

const hlsByAudio = new WeakMap<HTMLAudioElement, Hls>();
const logicalSrcByAudio = new WeakMap<HTMLAudioElement, string>();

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

        let networkRecoveries = 0;
        let mediaRecoveries = 0;

        hls.on(Hls.Events.ERROR, (_event, data) => {
            if (!data.fatal) return;
            if (hlsByAudio.get(audio) !== hls) return;

            if (data.type === Hls.ErrorTypes.NETWORK_ERROR && networkRecoveries < 1) {
                networkRecoveries++;
                hls.startLoad();
                return;
            }
            if (data.type === Hls.ErrorTypes.MEDIA_ERROR && mediaRecoveries < 1) {
                mediaRecoveries++;
                hls.recoverMediaError();
                return;
            }

            console.error(`[hls] Fatal error: type=${data.type} details=${data.details} url=${url}`);
            destroyHls(audio);
            opts?.onFatalError?.(`${data.type}:${data.details}`);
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
