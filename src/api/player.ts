import { YTMTrack, getQueueRecommendations, rateSong, searchMore } from './yt';
import type { TrackSource } from './source';
import { withVideoCredits } from './trackCredits';
import { projectNativeQueue } from './nativeQueueHandoff';
import { streamCache, CacheEntry } from './cache';
import { getStreamUrl, prefetchStreamUrl, getExpirationFromUrl, registerSoundCloudTrack, registerYandexTrack, ensureLoudness, ensureLocalLoudness, getLocalOverrideEntry } from './stream';
import { likedManager } from './likedManager';
import { deleteOverride, onOverrideChanged } from './localOverrides';
import { searchSoundCloud, isSoundCloudEnabled, interleaveMany, pickBestScMatch, isSoundCloudId, getScRecommendations, createTrackDedupIndex, getQueueDedupIndex } from './soundcloud';
import { searchYandex, isYandexEnabled, getYandexRecommendations, getYandexWaveTracks, yandexRotorFeedback, yandexPlayAudio } from './yandex';
import { DEFAULT_Q, type Band } from '../utils/equalizer';
import { EQ_SELECTION_KEY, FLAT_PRESET, SAVED_EQ_KEY, readEqualizerState, savedPreset, type EqualizerPreset, type EqualizerState } from '../utils/equalizerPresets';
import { attachAudioSource, detachAudioSource, getLogicalAudioSrc, hasAudioSource } from '../utils/hlsAudio';
import { t } from '../i18n';

// id станции rotor: "<тип>:<тег>" (user:onyourwave, genre:rap, activity:wake-up).
// Явный список типов, чтобы не спутать с route-id альбома Яндекса ("yandex:123").
const YANDEX_STATION_RE = /^(user|genre|activity|mood|epoch|personal|theme|author|local|editorial):[\w-]+$/i;

// Допустимые YT-контексты для get_watch_playlist: альбомы/плейлисты/миксы/MLCT.
// Произвольные sourceId вроде 'history', 'my-wave', поискового запроса или channelId (UC...)
// отбрасываются, иначе YouTube возвращает YTMusicServerError.
export function normalizeYouTubeRecommendationId(id: string | null | undefined): string | null {
    if (!id) return null;
    if (id === 'MLCT') return 'MLCT';
    const normalized = id.startsWith('VL') ? id.slice(2) : id;
    if (!normalized || normalized === 'LM') return null;
    if (normalized.startsWith('OLAK') || normalized.startsWith('PL') || normalized.startsWith('RD')) {
        return normalized;
    }
    return null;
}

export function isValidRecommendationContextId(id: string | null | undefined): id is string {
    if (!id) return false;
    return normalizeYouTubeRecommendationId(id) !== null || YANDEX_STATION_RE.test(id);
}

export type PlayerEventType = 'state' | 'tick' | 'buffer';
type PlayerCallback = (event: PlayerEventType) => void;

class PlayerStore {
    currentTrack: YTMTrack | null = null;
    queue: YTMTrack[] = [];
    queueIndex: number = -1;
    queueSourceId: string | null = null;
    queueSourceType: 'album' | 'artist' | 'playlist' | null = null;
    recommendationPlaylistId: string | null = null; 
    recommendations: YTMTrack[] = [];
    isRecommendationsLoading: boolean = false;
    private recommendationsRequestId: number = 0;
    private recommendationsInFlightKey: string | null = null;
    private recommendationsInFlightPromise: Promise<void> | null = null;
    isStreamLoading: boolean = false;
    hasStreamError: boolean = false;
    errorSkipCount: number = 0;
    isPlaying: boolean = false;
    currentTime: number = 0;
    duration: number = 0;
    buffered: { start: number, end: number }[] = [];
    volume: number = 80;
    private lastVolume: number = 80;
    shuffle: boolean = false;
    repeat: 'off' | 'all' | 'one' = 'off';
    autoplay: boolean = true;
    // Источники для радио/рекомендаций в очереди -- набор, а не эксклюзивный режим:
    // можно включить сразу YT+SC+Yandex, смешивание идёт автоматически при >1 активном.
    radioSources: TrackSource[] = ['youtube'];
    rpcEnabled: boolean = true;
    normalizationEnabled: boolean = true;
    isCurrentTrackLocal: boolean = false;

    private audioA: HTMLAudioElement;
    private audioB: HTMLAudioElement;
    private activePlayer: 'A' | 'B' = 'A';
    private preloadedTrackId: string | null = null;
    private preloadedEntry: CacheEntry | null = null;
    private preloadRevision: number = 0;
    private isPreloadingNext: boolean = false;

    private audioContext: AudioContext | null = null;
    private sourceA: MediaElementAudioSourceNode | null = null;
    private sourceB: MediaElementAudioSourceNode | null = null;
    private normalizationGain: GainNode | null = null;
    private filters: BiquadFilterNode[] = [];
    private eqState: EqualizerState = { activeId: FLAT_PRESET.id, bands: FLAT_PRESET.bands, saved: [] };
    private analyzer: AnalyserNode | null = null;
    private spectrumBins: Float32Array<ArrayBuffer> | null = null;
    private eqRevision = 0;
    private listeners: Set<PlayerCallback> = new Set();
    private tickListeners: Set<PlayerCallback> = new Set();
    private bufferListeners: Set<PlayerCallback> = new Set();
    private updateInterval: any = null;
    private playbackId: number = 0;
    private playingYouTubeAlternate = false;
    private consecutiveErrors: number = 0;
    private _seekedToEnd: boolean = false;

    private wtUrl: string | null = null;
    private originalQueue: YTMTrack[] = [];

    private wtCpn: string | null = null;
    // Запись в историю YouTube ушла вместе со стартом (send_playback), historyManager её не дублирует
    private wtPlaybackSent = false;
    private wtSessionStart: number = 0;
    private wtSegStart: number = 0;
    private wtNextFlushAt: number = 10;
    private wtPrevMediaTime: number = 0;

    // Текущее прослушивание Yandex-трека: по нему шлём /play-audio и feedback станции.
    private yaSession: { yandexId: string; albumId?: string; station: string | null; duration: number } | null = null;

    // Треки, для которых уже пробовали SC-фолбэк в текущей попытке воспроизведения (защита от цикла).
    private scFallbackTried = new Set<string>();
    private yandexFallbackTried = new Set<string>();

    constructor() {
        this.audioA = new Audio();
        this.audioB = new Audio();
        this.audioA.crossOrigin = "anonymous";
        this.audioB.crossOrigin = "anonymous";
        
        this.loadState();
        this.initCache();
        this.setupEventListeners();

        // Keep UI + current playback in sync with local overrides.
        onOverrideChanged((e) => {
            // Update any UI bound to player state (e.g., PlayerBar override icon).
            this.notify('state');

            const video_id = e.detail?.videoId;
            if (e.detail?.action === 'reset' || !!video_id) {
                this.preloadRevision++;
            }
            if (e.detail?.action === 'reset' || (video_id && video_id === this.preloadedTrackId)) {
                this.preloadedTrackId = null;
                this.preloadedEntry = null;
                const idle = this.idleAudio;
                if (hasAudioSource(idle)) {
                    detachAudioSource(idle);
                }
            }
            if (e.detail?.action === 'reset') {
                if (this.currentTrack) this.startPlayback(this.currentTrack, true);
                return;
            }
            if (!video_id) return;

            // If override was toggled for the currently playing track,
            // reload its source so `src` switches between file:// and remote stream.
            if (this.currentTrack?.id === video_id) {
                this.startPlayback(this.currentTrack, true);
            }
        });
    }

    private get activeAudio() {
        return this.activePlayer === 'A' ? this.audioA : this.audioB;
    }

    private get idleAudio() {
        return this.activePlayer === 'A' ? this.audioB : this.audioA;
    }

    private async initCache() {
        try {
            await streamCache.init();
            await streamCache.clearExpired();
            setInterval(() => streamCache.clearExpired(), 1000 * 60 * 60 * 3);
        } catch (e) {
            console.error('Player cache init failed', e);
        }
    }

    async initAudioContext() {
        if (this.audioContext) {
            if (this.audioContext.state === 'suspended') {
                await this.audioContext.resume();
            }
            return;
        }
        
        try {
            this.audioContext = new (window.AudioContext || (window as any).webkitAudioContext)();
            this.sourceA = this.audioContext.createMediaElementSource(this.audioA);
            this.sourceB = this.audioContext.createMediaElementSource(this.audioB);
            
            this.normalizationGain = this.audioContext.createGain();
            this.analyzer = this.audioContext.createAnalyser();
            this.analyzer.fftSize = 8192;
            this.analyzer.smoothingTimeConstant = 0.65;
            this.spectrumBins = new Float32Array(this.analyzer.frequencyBinCount);

            this.syncEQFilters();
            
            if (this.audioContext.state === 'suspended') {
                await this.audioContext.resume();
            }
        } catch (e) {
            console.error('Failed to init AudioContext:', e);
        }
    }

    private rebuildAudioChain() {
        if (!this.sourceA || !this.sourceB || !this.audioContext || !this.analyzer || !this.normalizationGain) return;

        this.sourceA.disconnect();
        this.sourceB.disconnect();
        this.normalizationGain.disconnect();
        this.filters.forEach(f => f.disconnect());
        this.analyzer.disconnect();

        // Connect both sources to normalization
        this.sourceA.connect(this.normalizationGain);
        this.sourceB.connect(this.normalizationGain);
        
        let lastNode: AudioNode = this.normalizationGain;

        // Only exact unity is bypassed; the plotted cascade uses the same rule.
        for (const f of this.filters) {
            if (f.gain.value !== 0) {
                lastNode.connect(f);
                lastNode = f;
            }
        }
        
        // 3. Analyzer
        lastNode.connect(this.analyzer);
        this.analyzer.connect(this.audioContext.destination);
        this.eqRevision++;
    }

    private syncEQFilters(previous?: Band[]) {
        if (!this.audioContext) return;
        const { bands } = this.eqState;
        let topologyChanged = !previous || this.filters.length !== bands.length;
        for (let i = 0; i < bands.length; i++) {
            const band = bands[i];
            if (this.filters[i] && previous?.[i] === band) continue;
            const filter = this.filters[i] ?? (this.filters[i] = this.audioContext.createBiquadFilter());
            topologyChanged ||= (filter.gain.value === 0) !== (band.gain === 0);
            if (filter.type !== band.type) filter.type = band.type;
            if (filter.frequency.value !== band.frequency) filter.frequency.value = band.frequency;
            if (filter.gain.value !== band.gain) filter.gain.value = band.gain;
            if (filter.Q.value !== band.Q) filter.Q.value = band.Q;
        }
        while (this.filters.length > bands.length) this.filters.pop()!.disconnect();
        if (topologyChanged) this.rebuildAudioChain();
        else this.eqRevision++;
    }

    getEQState = () => this.eqState;

    getEQBands() {
        return this.eqState.bands;
    }

    private changeEQ(bands: Band[], activeId: string | null, saved = this.eqState.saved) {
        const previous = this.eqState;
        if (bands === previous.bands && activeId === previous.activeId && saved === previous.saved) return;
        if (saved !== previous.saved) localStorage.setItem(SAVED_EQ_KEY, JSON.stringify(saved));
        localStorage.setItem(EQ_SELECTION_KEY, JSON.stringify(activeId ?? bands));
        this.eqState = { bands, activeId, saved };
        if (bands !== previous.bands) this.syncEQFilters(previous.bands);
        this.notify('state');
    }

    applyEQPreset(preset: EqualizerPreset) {
        this.changeEQ(preset.bands, preset.id);
    }

    saveEQPreset(name: string) {
        name = name.trim();
        if (!name || this.eqState.saved.some(p => p.name === name)) return false;
        const preset = savedPreset(name, this.eqState.bands);
        this.changeEQ(preset.bands, preset.id, [...this.eqState.saved, preset]);
        return true;
    }

    deleteEQPreset(id: string) {
        if (!this.eqState.saved.some(p => p.id === id)) return;
        const saved = this.eqState.saved.filter(p => p.id !== id);
        this.changeEQ(this.eqState.bands, this.eqState.activeId === id ? null : this.eqState.activeId, saved);
    }

    setBand(index: number, gain: number, frequency?: number, type?: BiquadFilterType, Q?: number) {
        const prev = this.eqState.bands[index];
        if (!prev) return;
        if (prev.gain === gain && (frequency === undefined || prev.frequency === frequency)
            && (type === undefined || prev.type === type) && (Q === undefined || prev.Q === Q)) return;
        const bands = this.eqState.bands.slice();
        bands[index] = { gain, frequency: frequency ?? prev.frequency, type: type ?? prev.type, Q: Q ?? prev.Q };
        this.changeEQ(bands, null);
    }

    addBand(frequency: number, gain: number) {
        const band: Band = { frequency: Math.max(20, Math.min(20000, frequency)), gain, type: 'peaking', Q: DEFAULT_Q };
        this.changeEQ([...this.eqState.bands, band], null);
    }

    removeBand(index: number) {
        if (!this.eqState.bands[index]) return;
        this.changeEQ(this.eqState.bands.filter((_, i) => i !== index), null);
    }

    /** Post-normalization, post-EQ FFT magnitudes (dBFS); borrowed until the next read. */
    getAnalyzerData() {
        if (!this.analyzer || !this.spectrumBins || this.audioContext?.state !== 'running' ||
            this.activeAudio.paused || this.activeAudio.ended) return null;
        this.analyzer.getFloatFrequencyData(this.spectrumBins);
        return this.spectrumBins;
    }

    getAnalyzerSampleRate() {
        return this.audioContext?.sampleRate ?? 0;
    }

    getEQRevision() {
        return this.eqRevision;
    }

    /** Evaluate the connected DSP nodes, not a separate approximation of their coefficients. */
    readEQResponse(frequencies: Float32Array<ArrayBuffer>, responseDb: Float32Array<ArrayBuffer>,
                   magnitude: Float32Array<ArrayBuffer>, phase: Float32Array<ArrayBuffer>) {
        responseDb.fill(0);
        for (const filter of this.filters) {
            if (filter.gain.value === 0) continue;
            filter.getFrequencyResponse(frequencies, magnitude, phase);
            for (let i = 0; i < responseDb.length; i++) {
                responseDb[i] += 20 * Math.log10(magnitude[i]);
            }
        }
    }

    /** Time-domain (oscilloscope) samples, 0–255 with 128 as the zero line. */
    getWaveformData() {
        if (!this.analyzer || !this.audioContext || this.audioContext.state !== 'running') return new Uint8Array(0);
        const data = new Uint8Array(this.analyzer.fftSize);
        this.analyzer.getByteTimeDomainData(data);
        return data;
    }

    private loadState() {
        try {
            this.eqState = readEqualizerState(localStorage);
            const savedVolume = localStorage.getItem('ytm-volume');
            if (savedVolume !== null) {
                this.volume = parseInt(savedVolume, 10);
                this.audioA.volume = this.volume / 100;
                this.audioB.volume = this.volume / 100;
            }

            const savedShuffle = localStorage.getItem('ytm-shuffle');
            if (savedShuffle !== null) {
                this.shuffle = savedShuffle === 'true';
            }

            const savedRepeat = localStorage.getItem('ytm-repeat');
            if (savedRepeat !== null) {
                this.repeat = savedRepeat as any;
            }

            const savedAutoplay = localStorage.getItem('ytm-autoplay');
            if (savedAutoplay !== null) {
                this.autoplay = savedAutoplay === 'true';
            }

            const savedRadioSources = localStorage.getItem('ytm-radio-sources');
            if (savedRadioSources) {
                try {
                    const parsed = JSON.parse(savedRadioSources);
                    if (Array.isArray(parsed)) {
                        const clean = parsed.filter((s): s is TrackSource => s === 'youtube' || s === 'soundcloud' || s === 'yandex');
                        if (clean.length > 0) this.radioSources = clean;
                    }
                } catch {}
            } else {
                // Миграция со старого эксклюзивного ytm-radio-mode.
                const savedRadioMode = localStorage.getItem('ytm-radio-mode');
                if (savedRadioMode === 'soundcloud') this.radioSources = ['soundcloud'];
                else if (savedRadioMode === 'hybrid') this.radioSources = ['youtube', 'soundcloud'];
            }

            const savedRPC = localStorage.getItem('ytm-rpc-enabled');
            if (savedRPC !== null) {
                this.rpcEnabled = savedRPC === 'true';
            }

            const savedNormalization = localStorage.getItem('ytm-normalization-enabled');
            if (savedNormalization !== null) {
                this.normalizationEnabled = savedNormalization === 'true';
            }

            this.queueSourceId = localStorage.getItem('ytm-queue-source');
            this.queueSourceType = localStorage.getItem('ytm-queue-source-type') as any;
            this.recommendationPlaylistId = localStorage.getItem('ytm-recommendation-id');

            const savedTrack = localStorage.getItem('ytm-last-track');
            if (savedTrack) {
                this.currentTrack = JSON.parse(savedTrack);
                this.duration = this.parseDuration(this.currentTrack?.duration || '0:00');
            }

            const savedQueue = localStorage.getItem('ytm-queue');
            if (savedQueue) {
                this.queue = JSON.parse(savedQueue);
            }

            const savedQueueIndex = localStorage.getItem('ytm-queue-index');
            if (savedQueueIndex !== null) {
                this.queueIndex = parseInt(savedQueueIndex, 10);
            }

            if (this.shuffle) {
                const savedOriginalQueue = localStorage.getItem('ytm-original-queue');
                this.originalQueue = savedOriginalQueue ? JSON.parse(savedOriginalQueue) : [...this.queue];
            }

            // Стартовые рекомендации запускаем после восстановления очереди,
            // чтобы дедупликация видела загруженные треки.
            if (this.currentTrack) this.fetchRecommendations(this.currentTrack.id);
            this.syncTrayPlaybackState();
        } catch (e) {
            console.error('Failed to load player state:', e);
        }
    }

    snapshotForNativeHandoff() {
        return projectNativeQueue({
            queue: this.queue,
            queueIndex: this.queueIndex,
            currentTrack: this.currentTrack,
            originalQueue: this.shuffle ? this.originalQueue : null,
            sourceId: this.queueSourceId,
            repeat: this.repeat,
            autoplay: this.autoplay,
        });
    }

    private saveStateTimer: any = null;
    private persistState() {
        try {
            localStorage.setItem('ytm-volume', this.volume.toString());
            localStorage.setItem('ytm-shuffle', this.shuffle.toString());
            localStorage.setItem('ytm-repeat', this.repeat);
            localStorage.setItem('ytm-autoplay', this.autoplay.toString());
            localStorage.setItem('ytm-radio-sources', JSON.stringify(this.radioSources));
            localStorage.setItem('ytm-rpc-enabled', this.rpcEnabled.toString());
            localStorage.setItem('ytm-normalization-enabled', this.normalizationEnabled.toString());
            localStorage.setItem('ytm-queue-source', this.queueSourceId || '');
            localStorage.setItem('ytm-queue-source-type', this.queueSourceType || '');
            localStorage.setItem('ytm-recommendation-id', this.recommendationPlaylistId || '');
            if (this.currentTrack) {
                localStorage.setItem('ytm-last-track', JSON.stringify(this.currentTrack));
            }
            
            // Limit queue size saved to local storage to avoid quota limits and stringify UI locks
            const queueToSave = this.queue.length > 500 ? this.queue.slice(0, 500) : this.queue;
            localStorage.setItem('ytm-queue', JSON.stringify(queueToSave));
            localStorage.setItem('ytm-queue-index', this.queueIndex.toString());
            if (this.shuffle && this.originalQueue.length > 0) {
                const origToSave = this.originalQueue.length > 500 ? this.originalQueue.slice(0, 500) : this.originalQueue;
                localStorage.setItem('ytm-original-queue', JSON.stringify(origToSave));
            } else {
                localStorage.removeItem('ytm-original-queue');
            }
        } catch (e) {
            console.error('Failed to save player state:', e);
        }
    }

    private saveState(immediate = false) {
        if (this.saveStateTimer) clearTimeout(this.saveStateTimer);
        if (immediate) {
            this.saveStateTimer = null;
            this.persistState();
            return;
        }
        this.saveStateTimer = setTimeout(() => {
            this.saveStateTimer = null;
            this.persistState();
        }, 1000);
    }

    subscribe(cb: PlayerCallback, options: { tick?: boolean, buffer?: boolean } = {}): () => void {
        this.listeners.add(cb);
        if (options.tick) this.tickListeners.add(cb);
        if (options.buffer) this.bufferListeners.add(cb);
        return () => { 
            this.listeners.delete(cb); 
            this.tickListeners.delete(cb);
            this.bufferListeners.delete(cb);
        };
    }

    private notify(event: PlayerEventType = 'state') {
        if (event === 'state') {
            this.updateRPC();
            this.syncTrayPlaybackState();
            this.listeners.forEach(cb => cb(event));
        } else if (event === 'tick') {
            this.tickListeners.forEach(cb => cb(event));
        } else if (event === 'buffer') {
            this.bufferListeners.forEach(cb => cb(event));
        }
    }

    private lastTrayStateKey: string = "";
    private syncTrayPlaybackState() {
        const track = this.currentTrack;
        const artist = track?.artists
            ?.map((a: unknown) => (typeof a === 'string' ? a : (a as { name?: string })?.name))
            .filter(Boolean)
            .join(', ') || undefined;
        const title = track?.title || undefined;
        const hasTrack = Boolean(track);
        const stateKey = `${hasTrack}|${this.isPlaying}|${track?.id ?? ''}|${title ?? ''}|${artist ?? ''}`;
        if (stateKey === this.lastTrayStateKey) return;
        this.lastTrayStateKey = stateKey;

        if (typeof window !== 'undefined') {
            (window as any)?.bridge?.setTrayPlaybackState?.({
                isPlaying: this.isPlaying,
                hasTrack,
                title,
                artist,
            });
        }
    }

    private lastRPCStatus: string = "";
    private updateRPC(force: boolean = false) {
        if (!this.rpcEnabled || !this.currentTrack || !this.isPlaying) {
            if (this.lastRPCStatus !== "cleared") {
                window.bridge.clearRPC();
                this.lastRPCStatus = "cleared";
            }
            return;
        }
        
        const statusKey = `${this.currentTrack.id}-${this.isPlaying}-${this.duration}`;
        if (!force && statusKey === this.lastRPCStatus) return;
        this.lastRPCStatus = statusKey;

        window.bridge.setRPC({
            title: this.currentTrack.title,
            artist: this.currentTrack.artists?.join(', ') || t('Unknown Artist'),
            isPlaying: this.isPlaying,
            thumbUrl: this.currentTrack.thumbUrl,
            duration: this.duration,
            currentTime: this.currentTime
        });
    }

    toggleRPC() {
        this.rpcEnabled = !this.rpcEnabled;
        this.saveState();
        this.updateRPC(true);
        this.notify('state');
    }

    toggleNormalization() {
        this.normalizationEnabled = !this.normalizationEnabled;
        this.saveState();
        this.applyNormalization(this.currentLoudness);
        this.notify('state');
    }

    private currentLoudness: number | null = null;
    private applyNormalization(loudness: number | null) {
        this.currentLoudness = loudness;
        if (!this.normalizationGain || !this.audioContext) return;

        let gainValue = 1.0;
        if (this.normalizationEnabled && loudness != null && loudness !== 0) {
            const targetGain = Math.pow(10, -loudness / 20);
            gainValue = Math.min(targetGain, 2.0); 
            
            console.log(
                `%c[player] Normalization applied: ${loudness}dB -> Gain: ${gainValue.toFixed(3)}`, 
                'color: #4CAF50; font-weight: bold;'
            );
        } else {
            console.log(
                `%c[player] Normalization: ${this.normalizationEnabled ? 'Zero loudness (default)' : 'Disabled by user'}. Gain set to 1.0.`, 
                'color: #888;'
            );
        }

        const now = this.audioContext.currentTime;
        this.normalizationGain.gain.cancelScheduledValues(now);
        this.normalizationGain.gain.setValueAtTime(this.normalizationGain.gain.value, now);
        this.normalizationGain.gain.linearRampToValueAtTime(gainValue, now + 0.5);
    }

    /** Догоняет громкость для стрима или локального файла, у которого ее еще нет. */
    private ensureLoudnessFor(trackId: string, entry: CacheEntry | null) {
        if (!entry || entry.loudness != null) return;
        const playbackId = this.playbackId;
        // Пока меряем, стартуем с типичной громкости, а не с гейна 1.0: SC и YT-мастеринг
        // лежит на +6..+9.7 дБ выше цели (замеры 2026-09-25), и без этого трек первые
        // секунды звучит заметно громче соседей, а потом резко проседает. Берем нижний
        // край, чтобы не утопить тихий трек.
        this.applyNormalization(6);
        const measure = entry.url.startsWith('file:///')
            ? ensureLocalLoudness(trackId)
            : ensureLoudness(trackId, entry.url);
        measure.then(l => {
            // трек мог смениться или перезапуститься, пока мерили -- гейн применяем только в той же сессии
            if (l != null && playbackId === this.playbackId && this.currentTrack?.id === trackId) {
                this.applyNormalization(l);
            }
        });
    }

    private lastBufferNotify: number = 0;
    private setupEventListeners() {
        [this.audioA, this.audioB].forEach((audio, idx) => {
            const playerLabel = idx === 0 ? 'A' : 'B';
            
            audio.addEventListener('play', () => {
                if (this.activePlayer !== playerLabel) return;
                if (this.isStreamLoading && !this.isPlaying) {
                    audio.pause();
                    return;
                }
                this.isPlaying = true;
                if (this.audioContext?.state === 'suspended') this.audioContext.resume();
                this.startTimer();
                this.notify('state');
            });

            audio.addEventListener('pause', () => {
                if (this.activePlayer !== playerLabel) return;
                if (this.isStreamLoading) return;
                this.isPlaying = false;
                this.stopTimer();
                this.notify('state');
            });

            audio.addEventListener('ended', () => {
                if (this.activePlayer !== playerLabel) return;
                if (this._seekedToEnd) { this._seekedToEnd = false; return; }
                console.log(`[player] Player ${playerLabel} ended`);
                this.wtFlush('ended');
                this.wtUrl = null;
                this.yaFinish('trackFinished');
                if (this.repeat === 'one') {
                    const currentUrl = getLogicalAudioSrc(audio);
                    const isExpired = currentUrl &&
                        getExpirationFromUrl(currentUrl) < Math.floor(Date.now() / 1000) + 30;
                    if (isExpired) {
                        this.startPlayback(this.currentTrack!, false, 0);
                    } else {
                        audio.currentTime = 0;
                        audio.play();
                    }
                } else {
                    this.next();
                }
            });

            audio.addEventListener('durationchange', () => {
                if (this.activePlayer !== playerLabel) return;
                if (audio.src && isFinite(audio.duration) && audio.duration > 0) {
                    if (this.duration !== audio.duration) {
                        this.duration = audio.duration;
                        this.notify('state');
                    }
                }
            });

            audio.addEventListener('progress', () => {
                if (this.activePlayer !== playerLabel) return;
                
                const now = Date.now();
                if (now - this.lastBufferNotify < 1000) return; // Throttle to 1s
                this.lastBufferNotify = now;

                if (audio.duration > 0 && isFinite(audio.duration)) {
                    const ranges = [];
                    for (let i = 0; i < audio.buffered.length; i++) {
                        ranges.push({
                            start: (audio.buffered.start(i) / audio.duration) * 100,
                            end: (audio.buffered.end(i) / audio.duration) * 100
                        });
                    }
                    this.buffered = ranges;
                    this.notify('buffer'); // Only notify buffer listeners
                }
            });

            audio.addEventListener('error', () => {
                if (this.activePlayer !== playerLabel) return;
                const err = audio.error;
                console.error(`Audio player ${playerLabel} error: code=${err?.code} message=${err?.message} src=${audio.currentSrc}`);
                // During loading, onMediaError in startPlayback handles the error.
                // Only intervene for mid-playback errors (after stream loaded).
                if (!this.isStreamLoading) {
                    this.recoverStream(audio);
                }
            });
        });

        if (typeof window !== 'undefined') {
            window.addEventListener('track-like-updated', ((e: CustomEvent) => {
                if (e.detail.status === 'success') {
                    const { id, likeStatus } = e.detail;
                    let changed = false;
                    
                    const matchesLikeId = (track: YTMTrack | null | undefined) =>
                        !!track && (track.id === id || track.likeTargetId === id);

                    if (matchesLikeId(this.currentTrack) && this.currentTrack?.likeStatus !== likeStatus) {
                        this.currentTrack!.likeStatus = likeStatus;
                        changed = true;
                    }
                    
                    for (const track of this.queue) {
                        if (matchesLikeId(track) && track.likeStatus !== likeStatus) {
                            track.likeStatus = likeStatus;
                            changed = true;
                        }
                    }
                    
                    for (const track of this.recommendations) {
                        if (matchesLikeId(track) && track.likeStatus !== likeStatus) {
                            track.likeStatus = likeStatus;
                            changed = true;
                        }
                    }
                    
                    if (changed) {
                        this.saveState(true);
                        this.notify('state');
                    }
                }
            }) as EventListener);
        }
    }

    // Закрываем прослушивание Yandex-трека: отчёт в историю (/play-audio) и, если трек
    // пришёл со станции, feedback rotor'у -- именно он двигает цепочку волны дальше.
    private yaFinish(reason: 'trackFinished' | 'skip') {
        const s = this.yaSession;
        if (!s) return;
        this.yaSession = null;
        const played = Math.min(this.currentTime, s.duration || this.currentTime);
        // Трек, доигранный до конца, для Яндекса всегда trackFinished -- даже если сюда
        // пришли по пути смены трека, а не по событию ended.
        const type = (s.duration > 0 && played >= s.duration - 3) ? 'trackFinished' : reason;
        if (s.station) yandexRotorFeedback(s.station, type, s.yandexId, played);
        yandexPlayAudio({
            yandexId: s.yandexId,
            albumId: s.albumId,
            duration: s.duration,
            played,
            endPosition: played,
        });
    }

    private yaStart(track: YTMTrack) {
        const station = YANDEX_STATION_RE.test(this.recommendationPlaylistId || '') ? this.recommendationPlaylistId : null;
        this.yaSession = {
            yandexId: track.yandexId!,
            albumId: track.yandexAlbumId,
            station,
            duration: this.parseDuration(track.duration),
        };
        if (station) yandexRotorFeedback(station, 'trackStarted', track.yandexId);
    }

    get ytHistorySent() { return this.wtPlaybackSent; }

    // Учёт на стороне YouTube как у веб-плеера: пинг playback на старте (запись в историю) и
    // пинги watchtime с тем же cpn. По cpn YouTube и привязывает время к записи, без него
    // трек в истории есть, а в Listen again и рекомендациях нет.
    private initWatchtime(entry: { watchtimeUrl?: string; playbackUrl?: string }) {
        if (!entry.watchtimeUrl) return;
        const a = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_';
        this.wtUrl = entry.watchtimeUrl;
        this.wtCpn = Array.from({length: 16}, () => a[Math.floor(Math.random() * 64)]).join('');
        this.wtSessionStart = Date.now();
        this.wtSegStart = 0;
        this.wtNextFlushAt = 10;
        this.wtPrevMediaTime = 0;
        // повтор после ошибки (isRetry) не заводит вторую запись в истории
        if (!entry.playbackUrl || this.wtPlaybackSent) return;
        this.wtPlaybackSent = true;
        (window as any).bridge.pyCall('send_playback', {
            playbackUrl: entry.playbackUrl,
            cpn: this.wtCpn,
            callId: Math.random().toString(36).slice(2),
        }).catch(() => {});
    }

    private wtAdvanceSchedule() {
        const next = [10, 20, 30].find(t => t > this.wtNextFlushAt);
        this.wtNextFlushAt = next ?? (this.wtNextFlushAt + 40);
    }

    private wtFlush(state: 'playing' | 'paused' | 'ended') {
        if (!this.wtUrl || !this.wtCpn) return;
        const cmt = this.currentTime;
        const st = this.wtSegStart;
        const rt = (Date.now() - this.wtSessionStart) / 1000;
        this.wtSegStart = cmt;
        this.wtAdvanceSchedule();
        (window as any).bridge.pyCall('send_watchtime', {
            watchtimeUrl: this.wtUrl,
            cpn: this.wtCpn,
            cmt: Math.round(cmt * 1000) / 1000,
            st: st.toFixed(3),
            et: cmt.toFixed(3),
            state,
            len: Math.round(this.duration),
            rt: Math.round(rt * 1000) / 1000,
            lact: Math.round(rt * 1000),
            callId: Math.random().toString(36).slice(2),
        }).catch(() => {});
    }

    private startTimer() {
        this.stopTimer();
        const active = this.activeAudio;
        if (!active.src || active.paused) return;

        this.updateInterval = setInterval(() => {
            if (active.src && !active.paused) {
                this.currentTime = active.currentTime;
                if (this.duration > 0 && (this.duration - this.currentTime) <= 5) {
                    this.preloadNextTrack();
                }
                if (this.wtUrl) {
                    const diff = this.currentTime - this.wtPrevMediaTime;
                    if (diff > 2 || diff < -0.1) {
                        while (this.wtNextFlushAt <= this.currentTime) this.wtAdvanceSchedule();
                        this.wtSegStart = this.currentTime;
                    }
                    this.wtPrevMediaTime = this.currentTime;
                    if (this.currentTime >= this.wtNextFlushAt) this.wtFlush('playing');
                }
                this.notify('tick');
            } else {
                this.stopTimer();
            }
        }, 600); // 600ms interval for better efficiency
    }

    // Регистрируем SC/Yandex-трек в реестре стримов до префетча, иначе prefetchStreamUrl
    // уйдёт в YouTube-путь и предзагрузка не сработает (бесшовность пропадёт).
    private ensureScRegistered(track?: YTMTrack | null) {
        if (track?.source === 'soundcloud' && track.scUrl) registerSoundCloudTrack(track.id, track.scUrl);
        else if (track?.source === 'yandex' && track.yandexId) registerYandexTrack(track.id, track.yandexId);
    }

    private async preloadNextTrack() {
        if (this.isPreloadingNext || this.preloadedTrackId || this.shuffle || this.repeat === 'one') return;

        const nextTrack = this.getNextTrackInQueue();
        if (!nextTrack || nextTrack.id === this.currentTrack?.id) return;

        const playbackId = this.playbackId;
        const rev = this.preloadRevision;
        this.isPreloadingNext = true;
        try {
            this.ensureScRegistered(nextTrack);
            let entry = await getLocalOverrideEntry(nextTrack.id);
            if (!entry) {
                entry = await streamCache.get(nextTrack.id);
            }
            if (!entry) {
                await prefetchStreamUrl(nextTrack.id, this.parseDuration(nextTrack.duration) || undefined);
                entry = await streamCache.get(nextTrack.id);
            }
            if (entry && rev === this.preloadRevision && playbackId === this.playbackId) {
                const idle = this.idleAudio;
                attachAudioSource(idle, entry.url, {
                    isHls: entry.isHls,
                    load: true,
                    onFatalError: () => {
                        if (this.activeAudio === idle && !this.isStreamLoading) {
                            this.recoverStream(idle);
                        } else if (this.preloadedTrackId === nextTrack.id) {
                            this.preloadedTrackId = null;
                            this.preloadedEntry = null;
                        }
                    },
                });
                this.preloadedTrackId = nextTrack.id;
                this.preloadedEntry = entry;
            }
        } catch (e) {
            console.error('[player] Preload failed', e);
        } finally {
            this.isPreloadingNext = false;
        }
    }

    private getNextTrackInQueue(): YTMTrack | null {
        if (this.queue.length - this.queueIndex <= 5 && this.recommendations.length < 5) {
            const currentId = this.currentTrack?.id || this.queue[this.queueIndex]?.id;
            if (currentId) {
                this.fetchRecommendations(currentId);
            }
        }
        if (this.queueIndex + 1 < this.queue.length) {
            return this.queue[this.queueIndex + 1];
        }
        if (this.autoplay && this.recommendations.length > 0) {
            return this.recommendations[0];
        }
        if (this.repeat === 'all' && this.queue.length > 0) {
            return this.queue[0];
        }
        return null;
    }

    private stopTimer() {
        if (this.updateInterval) {
            clearInterval(this.updateInterval);
            this.updateInterval = null;
        }
    }

    private resolveContextId(track: YTMTrack, recId: string | null, sourceId: string | null): string | null {
        for (const id of [recId, track.audioPlaylistId, track.playlistId, sourceId]) {
            if (isValidRecommendationContextId(id)) {
                return normalizeYouTubeRecommendationId(id) ?? id;
            }
        }
        return null;
    }

    private invalidatePendingRecommendations() {
        this.recommendationsRequestId++;
        this.recommendationsInFlightKey = null;
        this.recommendationsInFlightPromise = null;
        this.isRecommendationsLoading = false;
    }

    async playTrackList(tracks: YTMTrack[], startIndex: number = 0, sourceId: string | null = null, sourceType?: 'album' | 'artist' | 'playlist', recommendationId: string | null = null) {
        const targetTrack = tracks[startIndex];
        if (targetTrack && targetTrack.isAvailable === false) return;
        const availableTracks = tracks.filter(t => t.isAvailable !== false);
        const newIndex = availableTracks.findIndex(t => t.id === targetTrack?.id);
        if (newIndex !== -1) {
            // Если кликаем по треку в уже загруженном плейлисте с тем же порядком, переиспользуем
            // массив очереди и рекомендации, чтобы Virtuoso не перестраивал тысячи строк.
            const sameQueue = !this.shuffle
                && sourceId != null
                && this.queueSourceId === sourceId
                && this.queue.length === availableTracks.length
                && this.queue.every((t, i) => t.id === availableTracks[i].id);

            this.queueSourceId = sourceId;
            this.queueSourceType = sourceType || this.detectSourceType(sourceId);
            this.recommendationPlaylistId = this.resolveContextId(targetTrack, recommendationId, sourceId);
            this.errorSkipCount = 0;
            this.consecutiveErrors = 0;
            if (sameQueue) {
                this.queueIndex = newIndex;
            } else {
                this.recommendations = [];
                this.invalidatePendingRecommendations();
                if (this.shuffle) {
                    this.originalQueue = [...availableTracks];
                    this.queue = [...availableTracks];
                    for (let i = this.queue.length - 1; i > 0; i--) {
                        const j = Math.floor(Math.random() * (i + 1));
                        [this.queue[i], this.queue[j]] = [this.queue[j], this.queue[i]];
                    }
                    // move selected track to front
                    const si = this.queue.findIndex(t => t.id === targetTrack.id);
                    if (si > 0) [this.queue[0], this.queue[si]] = [this.queue[si], this.queue[0]];
                    this.queueIndex = 0;
                } else {
                    this.queue = availableTracks;
                    this.queueIndex = newIndex;
                }
            }
            await this.playCurrentTrack();
        }
    }

    private detectSourceType(id: string | null): any {
        if (!id) return null;
        if (id.startsWith('MPREb') || id.startsWith('OLAK')) return 'album';
        if (id.startsWith('UC') || id.startsWith('Fv')) return 'artist';
        if (id.startsWith('PL') || id.startsWith('RD') || id.startsWith('VL')) return 'playlist';
        return null;
    }

    updateQueueIfSourceMatches(sourceId: string, newTracks: YTMTrack[]) {
        if (this.queueSourceId === sourceId) {
            const availableTracks = newTracks.filter(t => t.isAvailable !== false);
            
            // Avoid unnecessary updates if queue is identical
            if (this.queue.length === availableTracks.length) {
                const isIdentical = this.queue.every((t, i) => t.id === availableTracks[i].id && t.likeStatus === availableTracks[i].likeStatus);
                if (isIdentical) return;
            }

            if (this.shuffle) {
                // Update originalQueue and patch track data in shuffled queue without reordering
                this.originalQueue = availableTracks;
                const freshById = new Map<string, YTMTrack>();
                for (const u of availableTracks) if (!freshById.has(u.id)) freshById.set(u.id, u);
                // Preserve in-memory likeStatus, API data may be stale
                this.queue = this.queue.map(t => {
                    const fresh = freshById.get(t.id);
                    return fresh ? { ...fresh, likeStatus: t.likeStatus === 'LIKE' ? 'LIKE' : (fresh.likeStatus ?? t.likeStatus) } : t;
                });
                // queueIndex stays, it refers to position in the shuffled queue
            } else {
                if (this.currentTrack) {
                    const newIndex = availableTracks.findIndex(t => t.id === this.currentTrack?.id);
                    if (newIndex !== -1) this.queueIndex = newIndex;
                }
                // Preserve in-memory likeStatus, API data may be stale
                const prevById = new Map<string, YTMTrack>();
                for (const u of this.queue) if (!prevById.has(u.id)) prevById.set(u.id, u);
                this.queue = availableTracks.map(t => {
                    const existing = prevById.get(t.id);
                    return existing ? { ...t, likeStatus: existing.likeStatus === 'LIKE' ? 'LIKE' : (t.likeStatus ?? existing.likeStatus) } : t;
                });
            }
            // Keep currentTrack reference in sync with queue object
            if (this.currentTrack && this.queueIndex >= 0 && this.queue[this.queueIndex]?.id === this.currentTrack.id) {
                this.currentTrack = this.queue[this.queueIndex];
            }
            this.saveState();
            this.notify('state');
        }
    }

    addToQueue(track: YTMTrack) {
        if (track.isAvailable === false) return;
        this.queue = [...this.queue, track];
        if (this.shuffle) this.originalQueue = [...this.originalQueue, track];
        this.recommendations = this.recommendations.filter(t => t.id !== track.id);
        this.saveState();
        this.notify('state');
    }

    removeFromQueue(index: number) {
        if (index < 0 || index >= this.queue.length) return;
        const removedId = this.queue[index].id;
        const newQueue = [...this.queue];
        newQueue.splice(index, 1);
        if (this.shuffle) this.originalQueue = this.originalQueue.filter(t => t.id !== removedId);
        if (index === this.queueIndex) {
            this.queue = newQueue;
            this.next();
        } else {
            if (index < this.queueIndex) this.queueIndex--;
            this.queue = newQueue;
            this.saveState();
            this.notify('state');
        }
    }

    moveInQueue(fromIndex: number, toIndex: number) {
        if (fromIndex < 0 || fromIndex >= this.queue.length || toIndex < 0 || toIndex >= this.queue.length || fromIndex === toIndex) return;
        const newQueue = [...this.queue];
        const track = newQueue[fromIndex];
        newQueue.splice(fromIndex, 1);
        newQueue.splice(toIndex, 0, track);
        let newQueueIndex = this.queueIndex;
        if (this.queueIndex === fromIndex) newQueueIndex = toIndex;
        else {
            if (fromIndex < this.queueIndex && toIndex >= this.queueIndex) newQueueIndex--;
            else if (fromIndex > this.queueIndex && toIndex <= this.queueIndex) newQueueIndex++;
        }
        this.queue = newQueue;
        this.queueIndex = newQueueIndex;
        this.saveState();
        this.notify('state');
    }

    playNext(track: YTMTrack) {
        if (track.isAvailable === false) return;
        if (this.queue.length === 0) this.playTrackList([track], 0);
        else {
            const newQueue = [...this.queue];
            newQueue.splice(this.queueIndex + 1, 0, track);
            this.queue = newQueue;
            if (this.shuffle) this.originalQueue = [...this.originalQueue, track];
            this.recommendations = this.recommendations.filter(t => t.id !== track.id);
            this.saveState();
            this.notify('state');
        }
    }

    async playSingle(track: YTMTrack, sourceId: string | null = null, sourceType?: 'album' | 'artist' | 'playlist', recommendationId: string | null = null) {
        if (track.isAvailable === false) return;
        this.queueSourceId = sourceId;
        this.queueSourceType = sourceType || this.detectSourceType(sourceId);
        this.recommendationPlaylistId = this.resolveContextId(track, recommendationId, sourceId);
        this.currentTrack = track;
        this.queue = [track];
        this.originalQueue = [track];
        this.queueIndex = 0;
        this.recommendations = [];
        this.invalidatePendingRecommendations();
        this.errorSkipCount = 0;
        this.consecutiveErrors = 0;
        await this.startPlayback(track);
    }

    async addToQueueAndPlay(track: YTMTrack) {
        if (track.isAvailable === false) return;
        const existingIndex = this.queue.findIndex(t => t.id === track.id);
        if (existingIndex !== -1) {
            this.queueIndex = existingIndex;
        } else {
            this.queue = [...this.queue, track];
            this.queueIndex = this.queue.length - 1;
        }
        this.recommendations = this.recommendations.filter(t => t.id !== track.id);
        await this.playCurrentTrack();
    }

    async addRecommendationsAndPlay(track: YTMTrack) {
        if (track.isAvailable === false) return;
        
        const trackIdx = this.recommendations.findIndex(t => t.id === track.id);
        if (trackIdx === -1) {
            await this.addToQueueAndPlay(track);
            return;
        }

        const toAdd = this.recommendations.slice(0, trackIdx + 1);
        const remaining = this.recommendations.slice(trackIdx + 1);

        this.queue = [...this.queue, ...toAdd];
        this.queueIndex = this.queue.length - 1; 
        this.recommendations = remaining;
        
        this.saveState();
        await this.playCurrentTrack();
    }

    private async playCurrentTrack() {
        if (this.queueIndex < 0 || this.queueIndex >= this.queue.length) return;
        this.currentTrack = this.queue[this.queueIndex];
        await this.startPlayback(this.currentTrack);
    }

    private async prefetchBuffer() {
        const index = this.queueIndex;
        if (index < 0) return;
        const targets: (YTMTrack | undefined)[] = [];
        if (index + 1 < this.queue.length) targets.push(this.queue[index + 1]);
        else if (this.autoplay && this.recommendations.length > 0) targets.push(this.recommendations[0]);
        if (index > 0) targets.push(this.queue[index - 1]);
        if (index + 2 < this.queue.length) targets.push(this.queue[index + 2]);
        for (const t of targets) {
            if (!t?.id) continue;
            this.ensureScRegistered(t);
            await prefetchStreamUrl(t.id, this.parseDuration(t.duration) || undefined);
        }
    }

    private async startPlayback(
        track: YTMTrack, isRetry = false, startTime = 0,
        alternate?: { track: YTMTrack; entry: CacheEntry }, skipYouTubeFallback = false,
    ) {
        const currentPlaybackId = ++this.playbackId;
        this.playingYouTubeAlternate = false;

        // Свежий (не ретрай) запуск трека снова даёт право на SC/Yandex-фолбэк.
        if (!isRetry) { this.scFallbackTried.delete(track.id); this.yandexFallbackTried.delete(track.id); }

        this.isStreamLoading = true;
        this.hasStreamError = false;
        this.isPlaying = true;
        this._seekedToEnd = false;

        this.stopTimer();
        detachAudioSource(this.audioA);
        detachAudioSource(this.audioB);

        this.activePlayer = 'A';
        this.preloadedTrackId = null;
        this.preloadedEntry = null;
        this.preloadRevision++;
        this.isPreloadingNext = false;
        this.isCurrentTrackLocal = false;

        // Предыдущий трек закрываем ДО сброса currentTime -- в нем еще лежит доигранная
        // позиция. На ретрае того же трека отчет не шлем: прослушивание не прерывалось.
        if (!isRetry) this.yaFinish('skip');

        await this.initAudioContext();
        if (currentPlaybackId !== this.playbackId) return;
        this.currentTime = startTime;
        this.duration = this.parseDuration(track.duration);
        this.buffered = [];
        this.wtFlush('paused');
        this.wtUrl = null;
        if (!isRetry) this.wtPlaybackSent = false;
        if (track.source === 'yandex' && track.yandexId) this.yaStart(track);
        this.saveState();
        this.notify('state');

        const nearQueueEnd = (this.queue.length - this.queueIndex) <= 20
            || this.queueSourceId === 'MLCT'
            || this.recommendationPlaylistId === 'MLCT'
            || !!this.recommendationPlaylistId?.startsWith('RD');
        if (nearQueueEnd && this.recommendations.length < 5) {
            this.fetchRecommendations(track.id);
        }

        const recover = async () => {
            if (currentPlaybackId !== this.playbackId) return;
            if (!this.isPlaying) {
                this.isStreamLoading = false;
                this.notify('state');
                return;
            }
            // Карточка по ссылке загружается одновременно с первой попыткой.
            if (this.currentTrack?.id === track.id) track = this.currentTrack;
            if (!isRetry) {
                void this.startPlayback(track, true, startTime);
                return;
            }
            if (!alternate && !skipYouTubeFallback) {
                const replacement = await this.findYouTubeFallback(track, currentPlaybackId);
                if (currentPlaybackId !== this.playbackId) return;
                if (!this.isPlaying) {
                    this.isStreamLoading = false;
                    this.notify('state');
                    return;
                }
                if (replacement) {
                    void this.startPlayback(track, true, startTime, replacement);
                    return;
                }
            }
            if (await this.tryScFallback(track, startTime, currentPlaybackId)) return;
            if (currentPlaybackId !== this.playbackId) return;
            if (await this.tryYandexFallback(track, startTime, currentPlaybackId)) return;
            if (currentPlaybackId === this.playbackId) this.handleFinalError();
        };

        try {
            // Гарантируем маршрутизацию SC/Yandex-стрима даже для треков из восстановленной очереди
            if (track.source === 'soundcloud' && track.scUrl) {
                registerSoundCloudTrack(track.id, track.scUrl);
            } else if (track.source === 'yandex' && track.yandexId) {
                registerYandexTrack(track.id, track.yandexId);
            }
            const tUrl = performance.now();
            // длительность из строки трека -- эталон, по которому бэкенд отличает клип
            // с чужой записью от нормального и при расхождении ищет версию нужной длины
            const entry = alternate?.entry ?? await getStreamUrl(track.id, isRetry, this.parseDuration(track.duration) || undefined);

            if (currentPlaybackId !== this.playbackId) return;

            if (entry) {
                const tUrlDone = performance.now();
                this.isCurrentTrackLocal = entry.url.startsWith('file:///');
                const streamTrack = alternate?.track ?? track;
                this.audioA.volume = this.volume / 100;
                this.audioB.volume = this.volume / 100;

                this.applyNormalization(entry.loudness ?? null);
                this.ensureLoudnessFor(streamTrack.id, entry);

                const onMediaError = async () => {
                    this.audioA.removeEventListener('error', onMediaError);
                    this.audioA.removeEventListener('canplay', onCanPlay);
                    if (currentPlaybackId !== this.playbackId) return;
                    if (this.isCurrentTrackLocal && !alternate) {
                        // File missing — remove override and retry with YTM stream
                        this.isCurrentTrackLocal = false;
                        await deleteOverride(track.id);
                        if (currentPlaybackId !== this.playbackId) return;
                        this.startPlayback(track, true, startTime);
                        return;
                    }
                    if (isRetry && (!streamTrack.source || streamTrack.source === 'youtube')) {
                        void streamCache.delete(streamTrack.id, entry.url);
                    }
                    await recover();
                };

                const onCanPlay = async () => {
                    this.audioA.removeEventListener('canplay', onCanPlay);
                    this.audioA.removeEventListener('error', onMediaError);
                    if (currentPlaybackId !== this.playbackId) return;
                    if (!this.isPlaying) {
                        this.isStreamLoading = false;
                        this.notify('state');
                        return;
                    }
                    try {
                        if (this.audioContext?.state === 'suspended') await this.audioContext.resume();
                        if (currentPlaybackId !== this.playbackId) return;
                        if (!this.isPlaying) {
                            this.isStreamLoading = false;
                            this.notify('state');
                            return;
                        }
                        if (startTime > 0) {
                            this.audioA.currentTime = startTime;
                            this.currentTime = startTime;
                        }
                        await this.audioA.play();
                        if (currentPlaybackId !== this.playbackId) return;
                        this.isStreamLoading = false;
                        if (!this.isPlaying) {
                            this.audioA.pause();
                            this.notify('state');
                            return;
                        }
                        this.playingYouTubeAlternate = !!alternate;
                        this.consecutiveErrors = 0;
                        this.errorSkipCount = 0;
                        console.log(`[perf] ${streamTrack.id}: ссылка ${(tUrlDone - tUrl).toFixed(0)}мс, аудио до canplay ${(performance.now() - tUrlDone).toFixed(0)}мс`);
                        this.notify('state');
                        if (alternate && (!track.source || track.source === 'youtube')
                            && this.currentTrack?.id === track.id && this.currentTrack.likeStatus === 'LIKE' &&
                            (!streamTrack.likeStatus || streamTrack.likeStatus === 'INDIFFERENT')) {
                            void likedManager.toggleLike(streamTrack, 'INDIFFERENT')
                                .catch(error => console.warn('[player] Could not like YouTube fallback', error));
                        }
                        this.initWatchtime(entry);
                        this.prefetchBuffer();
                    } catch (error) {
                        if (currentPlaybackId !== this.playbackId) return;
                        if (error instanceof DOMException && error.name === 'NotSupportedError') await onMediaError();
                        else {
                            this.isStreamLoading = false;
                            this.notify('state');
                        }
                    }
                };

                this.audioA.addEventListener('error', onMediaError);
                this.audioA.addEventListener('canplay', onCanPlay);
                attachAudioSource(this.audioA, entry.url, {
                    isHls: entry.isHls,
                    startTime,
                    onFatalError: () => {
                        if (currentPlaybackId !== this.playbackId) return;
                        if (this.isStreamLoading) {
                            void onMediaError();
                        } else if (this.activeAudio === this.audioA) {
                            this.recoverStream(this.audioA);
                        }
                    },
                });
                return;
            }
        } catch (error) {
            console.warn('[player] Could not load stream', error);
        }
        await recover();
    }

    private async findYouTubeFallback(track: YTMTrack, playbackId: number) {
        const normalize = (value: string) => value.normalize('NFKC').trim().toLowerCase();
        const isSc = track.source === 'soundcloud';
        const isYt = !track.source || track.source === 'youtube';
        if (!isYt && !isSc) return null;

        const artist = track.artists?.[0] || '';
        const title = normalize(track.title);
        const duration = this.parseDuration(track.duration);
        if (!title) return null;
        if (isYt && (!artist || !(duration > 0))) return null;

        try {
            if (isYt) {
                const songs: YTMTrack[] = await searchMore(`${artist} ${track.title}`, 0, 'songs');
                const artistName = normalize(artist);
                const seen = new Set([track.id]);
                let attempted = 0;
                for (const song of songs) {
                    if (playbackId !== this.playbackId) return null;
                    if (!song.id || seen.has(song.id) || song.isAvailable === false || normalize(song.title) !== title ||
                        normalize(song.artists?.[0] ?? '') !== artistName) continue;
                    const seconds = this.parseDuration(song.duration);
                    if (!(seconds > 0) || Math.abs(seconds - duration) > 5) continue;
                    seen.add(song.id);
                    const entry = await getStreamUrl(song.id, false, seconds);
                    if (entry && /^https:\/\/(?:[\w-]+\.)*googlevideo\.com\//i.test(entry.url)) return { track: song, entry };
                    if (++attempted === 3) break;
                }
                return null;
            }

            // SoundCloud-трек не воспроизвелся (например HLS-only): ищем точный оригинал на YouTube,
            // чтобы проиграть этот же трек вместо авто-скипа на следующий.
            const cleanAlnum = (value: string) => value
                .normalize('NFC')
                .toLowerCase()
                .replace(/[\(\[].*?[\)\]]/g, ' ')
                .replace(/[^a-zа-я\u04510-9]+/g, '');
            const splitTokens = (value: string) => value
                .normalize('NFC')
                .toLowerCase()
                .replace(/[\(\[].*?[\)\]]/g, ' ')
                .split(/[^a-zа-я\u04510-9]+/)
                .filter(tok => tok.length >= 2);

            const hasEmbeddedArtist = /\s[-|]\s/.test(track.title);
            const query = hasEmbeddedArtist
                ? track.title.trim()
                : [artist, track.title].filter(Boolean).join(' ').trim();
            if (!query) return null;

            const songs: YTMTrack[] = await searchMore(query, 0, 'songs');
            const scTitleNorm = cleanAlnum(track.title);
            const scArtistTokens = new Set(splitTokens((track.artists || []).join(' ')));
            const matched: Array<{ priority: number; diff: number; song: YTMTrack; seconds: number }> = [];
            const seen = new Set([track.id]);

            for (const song of songs) {
                if (playbackId !== this.playbackId) return null;
                if (!song.id || seen.has(song.id) || song.isAvailable === false) continue;
                const ytTitleNorm = cleanAlnum(song.title || '');
                if (!ytTitleNorm || !scTitleNorm) continue;
                const titleMatches = ytTitleNorm === scTitleNorm
                    || (ytTitleNorm.length >= 4 && scTitleNorm.includes(ytTitleNorm));
                if (!titleMatches) continue;

                const seconds = this.parseDuration(song.duration);
                if (duration > 0 && (!(seconds > 0) || Math.abs(seconds - duration) > 5)) continue;

                const ytArtistTokens = splitTokens((song.artists || []).join(' '));
                const artistMatches = ytArtistTokens.some(
                    tok => scArtistTokens.has(tok) || (tok.length >= 3 && scTitleNorm.includes(tok)),
                );
                // Для SC-перезаливов без имени артиста (SOURCE MUSIC / destiny) допускаем только
                // точное совпадение длинного названия (>= 12 симв.) и длительности +-5с.
                const exactLongTitle = ytTitleNorm === scTitleNorm && ytTitleNorm.length >= 12 && duration > 0;
                if (!artistMatches && !exactLongTitle) continue;

                seen.add(song.id);
                matched.push({
                    priority: artistMatches ? 0 : 1,
                    diff: duration > 0 ? Math.abs(seconds - duration) : 0,
                    song,
                    seconds,
                });
            }

            matched.sort((a, b) => a.priority - b.priority || a.diff - b.diff);
            let attempted = 0;
            for (const cand of matched) {
                if (playbackId !== this.playbackId) return null;
                const entry = await getStreamUrl(cand.song.id, false, cand.seconds || undefined);
                if (entry && /^https:\/\/(?:[\w-]+\.)*googlevideo\.com\//i.test(entry.url)) {
                    return { track: cand.song, entry };
                }
                if (++attempted === 3) break;
            }
        } catch (error) {
            console.warn('[player] Could not find YouTube fallback', error);
        }
        return null;
    }

    /**
     * YT-стрим не доступен -> ищем трек в SoundCloud по "artist title", матчим по метаданным и длительности
     * и играем из SC, регистрируя SC-URL на исходный track.id. Возвращает true, если фолбэк запущен.
     */
    private async tryScFallback(track: YTMTrack, startTime: number, playbackId: number): Promise<boolean> {
        if (!isSoundCloudEnabled() || track.source === 'soundcloud') return false;
        if (this.scFallbackTried.has(track.id)) return false;
        this.scFallbackTried.add(track.id);

        const query = [track.artists?.[0], track.title].filter(Boolean).join(' ').trim();
        if (!query) return false;
        console.log(`[player] YT unavailable for ${track.id}, trying SoundCloud fallback: "${query}"`);

        const results = await searchSoundCloud(query);
        if (playbackId !== this.playbackId || !this.isPlaying) return false;
        const match = pickBestScMatch(results, this.parseDuration(track.duration), 15, track);
        if (!match?.scUrl) {
            console.warn(`[player] SoundCloud fallback found no match for "${query}"`);
            return false;
        }

        registerSoundCloudTrack(track.id, match.scUrl);
        track.scUrl = match.scUrl;
        track.source = 'soundcloud';
        if (this.currentTrack?.id === track.id) this.currentTrack = { ...this.currentTrack, scUrl: match.scUrl, source: 'soundcloud' };
        const qi = this.queue.findIndex(t => t.id === track.id);
        if (qi !== -1) this.queue[qi] = { ...this.queue[qi], scUrl: match.scUrl, source: 'soundcloud' };
        this.notify('state');
        this.saveState();

        // isRetry=true: не сбрасываем scFallbackTried, чтобы при провале и SC не зациклиться.
        await this.startPlayback(this.currentTrack ?? track, true, startTime);
        return true;
    }

    /**
     * Аналог tryScFallback для Yandex Music: если YT (и SC) недоступны, ищем трек
     * в Yandex по "artist title" и играем оттуда.
     */
    private async tryYandexFallback(track: YTMTrack, startTime: number, playbackId: number): Promise<boolean> {
        if (!isYandexEnabled() || track.source === 'yandex') return false;
        if (this.yandexFallbackTried.has(track.id)) return false;
        this.yandexFallbackTried.add(track.id);

        const query = [track.artists?.[0], track.title].filter(Boolean).join(' ').trim();
        if (!query) return false;
        console.log(`[player] YT/SC unavailable for ${track.id}, trying Yandex fallback: "${query}"`);

        const results = await searchYandex(query);
        if (playbackId !== this.playbackId || !this.isPlaying) return false;
        const match = pickBestScMatch(results, this.parseDuration(track.duration), 15, track);
        if (!match?.yandexId) {
            console.warn(`[player] Yandex fallback found no match for "${query}"`);
            return false;
        }

        track.yandexId = match.yandexId;
        track.yandexAlbumId = match.yandexAlbumId;
        track.source = 'yandex';
        if (this.currentTrack?.id === track.id) this.currentTrack = { ...this.currentTrack, yandexId: match.yandexId, yandexAlbumId: match.yandexAlbumId, source: 'yandex' };
        const qi = this.queue.findIndex(t => t.id === track.id);
        if (qi !== -1) this.queue[qi] = { ...this.queue[qi], yandexId: match.yandexId, yandexAlbumId: match.yandexAlbumId, source: 'yandex' };
        this.notify('state');
        this.saveState();

        await this.startPlayback(this.currentTrack ?? track, true, startTime);
        return true;
    }

    private handleFinalError() {
        this.isStreamLoading = false;
        if (!this.isPlaying) {
            this.hasStreamError = true;
            this.notify('state');
            return;
        }
        const failedTitle = this.currentTrack?.title;
        this.consecutiveErrors++;
        this.errorSkipCount++;
        const hasNext = this.queueIndex + 1 < this.queue.length
            || this.repeat === 'all'
            || (this.autoplay && this.recommendations.length > 0);
        const willSkip = this.consecutiveErrors < 3 && hasNext;

        if (failedTitle && typeof window !== 'undefined' && typeof window.dispatchEvent === 'function' && typeof CustomEvent !== 'undefined') {
            window.dispatchEvent(new CustomEvent('app-toast', {
                detail: {
                    message: willSkip
                        ? t('Track "{title}" is unavailable, skipping to next', { title: failedTitle })
                        : t('Could not play "{title}"', { title: failedTitle }),
                    type: 'error',
                },
            }));
        }

        if (this.consecutiveErrors >= 3) {
            this.consecutiveErrors = 0;
            this.isPlaying = false;
            this.hasStreamError = true;
            this.notify('state');
        } else {
            this.notify('state');
            this.next(true);
        }
    }

    applySharedVideoCard(card: YTMTrack) {
        if (!this.queue.some(t => t.id === card.id)) return;
        const hydrate = (t: YTMTrack) => t.id !== card.id ? t : {
            ...withVideoCredits(t, card),
            title: card.title || t.title,
            duration: t.duration || card.duration,
            thumbUrl: card.thumbUrl || t.thumbUrl,
        };
        this.queue = this.queue.map(hydrate);
        this.originalQueue = this.originalQueue.map(hydrate);
        if (this.currentTrack?.id === card.id) this.currentTrack = hydrate(this.currentTrack);
        this.saveState();
        this.notify('state');
    }

    async startRadio(track: YTMTrack, startTime = 0) {
        if (track.isAvailable === false) return;
        const alreadyPlayingThisTrack = this.currentTrack?.id === track.id && !this.hasStreamError
            && (this.isStreamLoading ? startTime === 0 : hasAudioSource(this.activeAudio));
        if (this.currentTrack?.id === track.id && this.currentTrack.artistIds?.some(Boolean)) {
            track = withVideoCredits(track, this.currentTrack);
        }
        this.queueSourceId = null;
        this.queueSourceType = null;
        // Для SC/Yandex-трека YT-плейлист RDAMVM невалиден (нет YT videoId) — радио пойдёт
        // через соответствующий источник (fetchRecommendations).
        this.recommendationPlaylistId = (track.source === 'soundcloud' || track.source === 'yandex') ? null : 'RDAMVM' + track.id;
        this.currentTrack = track;
        this.queue = [track];
        this.originalQueue = [track];
        this.queueIndex = 0;
        this.recommendations = [];
        this.invalidatePendingRecommendations();
        this.notify('state');
        // Трек уже играет -- не сбрасывать позицию и не перезапрашивать стрим заново.
        if (!alreadyPlayingThisTrack) {
            await this.startPlayback(track, false, startTime);
            // startPlayback уже запустил fetchRecommendations для нового трека -- ждем его без дубля.
            if (this.currentTrack?.id === track.id && this.recommendationsInFlightPromise) {
                await this.recommendationsInFlightPromise;
            }
        } else {
            if (startTime > 0) this.seek(startTime);
            if (!this.isPlaying) await this.togglePlay();
            if (this.currentTrack?.id === track.id) await this.fetchRecommendations(track.id, true);
        }
    }

    async refreshRecommendations() {
        if (!this.currentTrack) return;
        const sources = this.resolveRecommendationSources(this.currentTrack.id);
        const requestKey = this.getRecommendationsRequestKey(this.currentTrack.id, sources);
        if (this.isRecommendationsLoading && this.recommendationsInFlightKey === requestKey) return;
        await this.fetchRecommendations(this.currentTrack.id, true);
    }

    private resolveRecommendationSources(videoId: string): Set<TrackSource> {
        const isMlct = this.queueSourceId === 'MLCT' || this.recommendationPlaylistId === 'MLCT';
        const seedTrack = (this.currentTrack?.id === videoId) ? this.currentTrack : this.queue.find(t => t.id === videoId);
        const seedIsSc = seedTrack?.source === 'soundcloud' || isSoundCloudId(videoId);
        const seedIsYandex = seedTrack?.source === 'yandex';

        // Реально доступные источники = выбранные пользователем ∩ глобально включенные.
        const globallyEnabled = new Set<TrackSource>(['youtube']);
        if (isSoundCloudEnabled()) globallyEnabled.add('soundcloud');
        if (isYandexEnabled()) globallyEnabled.add('yandex');
        const sources = new Set(this.radioSources.filter(s => globallyEnabled.has(s)));
        if (sources.size === 0) sources.add('youtube');

        if (isMlct) {
            sources.clear();
            sources.add('youtube');
        }
        // От SC/Yandex-трека нельзя построить YT-радио (нет YT videoId) -- платформа сида
        // участвует всегда, даже если сейчас не выбрана в переключателе.
        if (seedIsSc) sources.add('soundcloud');
        if (seedIsYandex) sources.add('yandex');
        return sources;
    }

    private getRecommendationsRequestKey(videoId: string, sources: Set<TrackSource>): string {
        return `${videoId}|${this.recommendationPlaylistId ?? ''}|${Array.from(sources).sort().join(',')}`;
    }

    private fetchRecommendations(videoId: string, forceReplace = false): Promise<void> {
        const sources = this.resolveRecommendationSources(videoId);
        const requestKey = this.getRecommendationsRequestKey(videoId, sources);
        // Не дублируем уже идущий запрос для того же трека и контекста, но любой новый трек,
        // смена источников или forceReplace вытесняют устаревший запрос через счетчик reqId.
        if (this.isRecommendationsLoading && this.recommendationsInFlightKey === requestKey && !forceReplace) {
            return this.recommendationsInFlightPromise ?? Promise.resolve();
        }

        const reqId = ++this.recommendationsRequestId;
        this.recommendationsInFlightKey = requestKey;
        this.isRecommendationsLoading = true;
        this.notify('state');

        const task = (async () => {
            try {
                if (sources.size === 1) {
                    const only = sources.values().next().value as TrackSource;
                    if (only === 'soundcloud') await this.fetchSoundCloudRadio(videoId, forceReplace, reqId);
                    else if (only === 'yandex') await this.fetchYandexRadio(videoId, forceReplace, reqId);
                    else await this.fetchYouTubeRecommendations(videoId, forceReplace, reqId);
                } else {
                    await this.fetchMultiSourceRecommendations(videoId, forceReplace, sources, reqId);
                }
            } catch (e) { console.error('[player] Failed to fetch recommendations:', e); }
            finally {
                if (reqId === this.recommendationsRequestId) {
                    this.isRecommendationsLoading = false;
                    this.recommendationsInFlightKey = null;
                    this.recommendationsInFlightPromise = null;
                    this.notify('state');
                }
            }
        })();

        this.recommendationsInFlightPromise = task;
        return task;
    }


    // Seeding альбома/плейлиста/RD работает только в этом режиме.
    private async fetchYouTubeRecommendations(videoId: string, forceReplace: boolean, reqId: number) {
        const track = (this.currentTrack?.id === videoId) ? this.currentTrack : this.queue.find(t => t.id === videoId);
        const rawRid = track ? this.resolveContextId(track, this.recommendationPlaylistId, this.queueSourceId) : (this.recommendationPlaylistId || this.queueSourceId);
        const rid = normalizeYouTubeRecommendationId(rawRid);
        const { tracks } = await getQueueRecommendations(videoId, rid);
        if (reqId !== this.recommendationsRequestId || this.currentTrack?.id !== videoId) return;
        if (tracks.length > 0) {
            const qIds = new Set(this.queue.map(t => t.id));
            if (this.queue.length <= 1 && rid && (rid.startsWith('OLAK') || rid.startsWith('PL') || rid.startsWith('RD') || rid === 'MLCT')) {
                const currentIndex = tracks.findIndex(t => t.id === videoId);
                if (currentIndex !== -1) {
                    const seed = this.currentTrack;
                    const result = tracks[currentIndex];
                    const seedItem = {
                        ...(seed.artistIds?.some(Boolean) ? withVideoCredits(result, seed) : result),
                        likeStatus: seed.likeStatus ?? result.likeStatus,
                    };
                    if (rid.startsWith('RD')) {
                        // Радио (в т.ч. RDAMVM от startRadio): сид всегда первый, остальное -- следом.
                        // YouTube не гарантирует позицию сида в сыром ответе радио-микса.
                        const rest = tracks.filter((_, i) => i !== currentIndex);
                        this.queue = [seedItem, ...rest];
                        this.queueIndex = 0;
                        this.currentTrack = this.queue[0];
                    } else {
                        // Альбом/плейлист/MLCT: сохраняем естественный порядок, сид остаётся на своей позиции.
                        const fullQueue = tracks.map((t, i) => i === currentIndex ? seedItem : t);
                        this.queue = fullQueue;
                        this.queueIndex = currentIndex;
                        this.currentTrack = this.queue[currentIndex];
                    }
                    this.recommendations = [];
                    this.recommendationPlaylistId = null;
                    this.saveState();
                    this.notify('state');
                    return;
                }
            }
            const availableTracks = tracks.filter(t => t.isAvailable !== false && !qIds.has(t.id));
            this.applyRecommendations(availableTracks, forceReplace);
            if (rid && (rid.startsWith('OLAK') || rid.startsWith('PL') || rid.startsWith('RD'))) {
                this.recommendationPlaylistId = null;
                this.saveState();
            }
        }
    }

    private scRadioQuery(videoId: string): { track: YTMTrack | undefined, query: string } {
        const track = (this.currentTrack?.id === videoId) ? this.currentTrack : this.queue.find(t => t.id === videoId);
        const query = [track?.artists?.[0], track?.title].filter(Boolean).join(' ').trim();
        return { track, query };
    }

    private applyRecommendations(fresh: YTMTrack[], forceReplace: boolean) {
        if (fresh.length === 0) return;
        const queueIndex = getQueueDedupIndex(this.queue);
        const recsIndex = forceReplace ? null : createTrackDedupIndex(this.recommendations);
        const batchIndex = createTrackDedupIndex();
        const batchDeduped: YTMTrack[] = [];
        for (const t of fresh) {
            if (!batchIndex.has(t) && !queueIndex.has(t) && (!recsIndex || !recsIndex.has(t))) {
                batchIndex.add(t);
                batchDeduped.push(t);
            }
        }
        if (batchDeduped.length < fresh.length) {
            console.log(`[dedup] ${fresh.length} -> ${batchDeduped.length} (removed ${fresh.length - batchDeduped.length} cross-platform dups)`);
        }
        if (forceReplace || this.recommendations.length === 0) {
            this.recommendations = batchDeduped.slice(0, 200);
        } else {
            this.recommendations = [...this.recommendations, ...batchDeduped].slice(0, 150);
        }

        // Auto-expand queue for MLCT supermix
        if (this.queueSourceId === 'MLCT' || this.recommendationPlaylistId === 'MLCT') {
            const qIds = new Set(this.queue.map(t => t.id));
            const freshQueue = batchDeduped.filter(t => !qIds.has(t.id));
            if (freshQueue.length > 0) {
                this.queue = [...this.queue, ...freshQueue];
                this.saveState();
                this.notify('state');
            }
        }
    }

    // SC-радио от трека: сначала track-related (качество + персонализация при авторизации),
    // затем фолбэк на поиск по «artist title».
    private async scRadioTracks(videoId: string): Promise<YTMTrack[]> {
        const { track, query } = this.scRadioQuery(videoId);
        const url = track?.scUrl || (isSoundCloudId(videoId) ? videoId : undefined);
        let scTracks: YTMTrack[] = [];

        // Если сид -- YT-трек (нет SC-ссылки), ищем матченый SC-трек для related-рекомендаций.
        if (!url && !track?.scId && query) {
            const match = await searchSoundCloud(query, 3);
            const best = pickBestScMatch(match, this.parseDuration(track?.duration || '0:00'), 15, track);
            if (best?.scUrl) {
                scTracks = await getScRecommendations({ scId: best.scId, url: best.scUrl });
            }
        }

        // Обычный путь: related от SC-трека.
        if (scTracks.length === 0) {
            scTracks = await getScRecommendations({ scId: track?.scId, url });
        }

        // Добираем поиском, если related дал мало.
        if (scTracks.length < 10 && query) {
            const extra = await searchSoundCloud(query, 25);
            const ids = new Set(scTracks.map(t => t.id));
            scTracks = [...scTracks, ...extra.filter(t => !ids.has(t.id))];
        }
        return scTracks;
    }

    private async fetchSoundCloudRadio(videoId: string, forceReplace: boolean, reqId: number) {
        const scTracks = await this.scRadioTracks(videoId);
        if (reqId !== this.recommendationsRequestId || this.currentTrack?.id !== videoId) return;
        const qIds = new Set(this.queue.map(t => t.id));
        const fresh = scTracks.filter(t => t.id !== videoId && !qIds.has(t.id));
        this.applyRecommendations(fresh, forceReplace);
    }

    // Yandex-радио от трека: related по yandexId, либо поиск по «artist title» как фолбэк/добор.
    // Зеркалит scRadioTracks.
    private async yandexRadioTracks(videoId: string): Promise<YTMTrack[]> {
        const { track, query } = this.scRadioQuery(videoId);
        let yandexTracks: YTMTrack[] = [];

        if (!track?.yandexId && query) {
            const match = await searchYandex(query, 3);
            const best = pickBestScMatch(match, this.parseDuration(track?.duration || '0:00'), 15, track);
            if (best?.yandexId) yandexTracks = await getYandexRecommendations(best.yandexId);
        }
        if (yandexTracks.length === 0) {
            yandexTracks = await getYandexRecommendations(track?.yandexId);
        }
        if (yandexTracks.length < 10 && query) {
            const extra = await searchYandex(query, 25);
            const ids = new Set(yandexTracks.map(t => t.id));
            yandexTracks = [...yandexTracks, ...extra.filter(t => !ids.has(t.id))];
        }
        return yandexTracks;
    }

    private async fetchYandexRadio(videoId: string, forceReplace: boolean, reqId: number) {
        // Волна Яндекса продолжается своей же станцией: rotor отдает по 5 треков, и без
        // этого после первой пятерки поток подменялся радио по похожим (tracks_similar).
        const station = this.recommendationPlaylistId;
        if (station && YANDEX_STATION_RE.test(station)) {
            const seed = (this.currentTrack?.id === videoId) ? this.currentTrack : this.queue.find(t => t.id === videoId);
            const next = await getYandexWaveTracks(station, seed?.yandexId);
            if (reqId !== this.recommendationsRequestId || this.currentTrack?.id !== videoId) return;
            const qIds = new Set(this.queue.map(t => t.id));
            const fresh = next.filter(t => t.id !== videoId && !qIds.has(t.id));
            if (fresh.length > 0) {
                this.applyRecommendations(fresh, forceReplace);
                return;
            }
        }
        const yandexTracks = await this.yandexRadioTracks(videoId);
        if (reqId !== this.recommendationsRequestId || this.currentTrack?.id !== videoId) return;
        const qIds = new Set(this.queue.map(t => t.id));
        const fresh = yandexTracks.filter(t => t.id !== videoId && !qIds.has(t.id));
        this.applyRecommendations(fresh, forceReplace);
    }

    // 2+ источников одновременно (замена старого жесткого fetchHybridRecommendations):
    // тянем каждый активный источник параллельно, чистим кросс-платформенные дубли,
    // чередуем round-robin через interleaveMany.
    private async fetchMultiSourceRecommendations(videoId: string, forceReplace: boolean, sources: Set<TrackSource>, reqId: number) {
        const { track, query } = this.scRadioQuery(videoId);
        const seedIsSc = track?.source === 'soundcloud' || isSoundCloudId(videoId);
        const seedIsYandex = track?.source === 'yandex';
        const seedIsForeign = seedIsSc || seedIsYandex;

        let ytPromise: Promise<YTMTrack[]> = Promise.resolve([]);
        if (sources.has('youtube')) {
            let ytSeedId: string | null = videoId;
            let rid: string | null = null;
            if (seedIsForeign) {
                // От SC/Yandex-id YT-рекомендаций нет: матчим к YouTube по "artist title".
                ytSeedId = query ? await this.findYouTubeSeed(query, track) : null;
                if (reqId !== this.recommendationsRequestId || this.currentTrack?.id !== videoId) return;
            } else {
                const rawRid = track ? this.resolveContextId(track, this.recommendationPlaylistId, this.queueSourceId) : (this.recommendationPlaylistId || this.queueSourceId);
                rid = normalizeYouTubeRecommendationId(rawRid);
            }
            ytPromise = ytSeedId ? getQueueRecommendations(ytSeedId, rid).then(r => r.tracks || []) : Promise.resolve([]);
        }
        const scPromise = sources.has('soundcloud') ? this.scRadioTracks(videoId) : Promise.resolve([]);
        const yandexPromise = sources.has('yandex') ? this.yandexRadioTracks(videoId) : Promise.resolve([]);

        const [ytRes, scTracks, yandexTracks] = await Promise.all([ytPromise, scPromise, yandexPromise]);
        if (reqId !== this.recommendationsRequestId || this.currentTrack?.id !== videoId) return;
        const qIds = new Set(this.queue.map(t => t.id));
        const ytFresh = ytRes.filter(t => t.isAvailable !== false && t.id !== videoId && !qIds.has(t.id));
        const scFresh = scTracks.filter(t => t.id !== videoId && !qIds.has(t.id));
        const yandexFresh = yandexTracks.filter(t => t.id !== videoId && !qIds.has(t.id));

        // Убираем кросс-платформенные дубли: SC/Yandex сверяем с YT и друг с другом.
        const ytIndex = createTrackDedupIndex(ytFresh);
        const scDeduped = scFresh.filter(sc => !ytIndex.has(sc));
        const scIndex = createTrackDedupIndex(scDeduped);
        const yandexDeduped = yandexFresh.filter(yx => !ytIndex.has(yx) && !scIndex.has(yx));

        if (forceReplace) this.recommendations = [];
        this.applyRecommendations(interleaveMany([ytFresh, scDeduped, yandexDeduped]), forceReplace);
    }

    // Подбираем YouTube-видео под SC-трек (для гибрид-рекомендаций от SC-сида).
    private async findYouTubeSeed(query: string, track?: YTMTrack): Promise<string | null> {
        try {
            const candidates = await searchMore(query, 0, 'songs');
            const match = pickBestScMatch(candidates, this.parseDuration(track?.duration || '0:00'), 15, track);
            return match?.id || (!track ? candidates[0]?.id : null) || null;
        } catch {
            return null;
        }
    }

    async togglePlay() {
        if (!this.currentTrack) return;
        await this.initAudioContext();
        if (this.isStreamLoading) {
            this.isPlaying = !this.isPlaying;
            if (!this.isPlaying) this.activeAudio.pause();
            this.notify('state');
            return;
        }

        const currentUrl = getLogicalAudioSrc(this.activeAudio);
        // Check if URL is expired or close to it (within 30 seconds)
        // Local files (file:///) don't expire.
        const isExpired = currentUrl && 
                         !this.isCurrentTrackLocal && 
                         getExpirationFromUrl(currentUrl) < Math.floor(Date.now() / 1000) + 30;

        if (this.hasStreamError || (!hasAudioSource(this.audioA) && !hasAudioSource(this.audioB)) || isExpired) { 
            const savedTime = this.activeAudio.currentTime;
            await this.startPlayback(this.currentTrack, false, isExpired ? savedTime : 0); 
            return; 
        }

        if (this.isPlaying) this.activeAudio.pause();
        else {
            try {
                await this.activeAudio.play();
            } catch (error: unknown) {
                if ((error as DOMException).name !== 'NotAllowedError') {
                    this.recoverStream(this.activeAudio);
                }
            }
        }
    }

    private recoverStream(audio: HTMLAudioElement) {
        const track = this.currentTrack;
        if (!track || this.isCurrentTrackLocal || this.isStreamLoading) return;

        // Signed URL у SoundCloud может истечь уже после успешной загрузки трека.
        // isRetry принудительно обходит кэш и не позволяет зациклить восстановление.
        const savedTime = Number.isFinite(audio.currentTime) ? audio.currentTime : 0;
        void this.startPlayback(track, true, savedTime, undefined, this.playingYouTubeAlternate);
    }

    async next(fromError: boolean = false) {
        if (this.queue.length === 0) return;

        let nextIndex = this.queueIndex;
        let isSeamless = false;

        nextIndex++;
        if (nextIndex >= this.queue.length) {
            if (this.repeat === 'all') nextIndex = 0;
            else if (this.autoplay && this.recommendations.length > 0) {
                const nextTrack = this.recommendations[0];
                this.queue = [...this.queue, nextTrack];
                this.recommendations = this.recommendations.slice(1);
            } else {
                this.isPlaying = false;
                this.hasStreamError = fromError;
                this.notify('state'); this.saveState(); return;
            }
        }

        const nextTrack = this.queue[nextIndex];

        if (!this.shuffle && this.preloadedTrackId === nextTrack.id) {
            this.playbackId++;
            this.preloadRevision++;
            const prevAudio = this.activeAudio;
            this.playingYouTubeAlternate = false;
            this.wtFlush('paused');
            this.wtUrl = null;
            this.wtPlaybackSent = false;
            // Бесшовный переход идёт мимо startPlayback -- отчёты Яндексу закрываем и
            // открываем здесь сами, иначе прослушивание такого трека теряется.
            this.yaFinish('skip');
            this.activePlayer = this.activePlayer === 'A' ? 'B' : 'A';
            const nextAudio = this.activeAudio;

            this.queueIndex = nextIndex;
            this.currentTrack = nextTrack;
            this.duration = this.parseDuration(nextTrack.duration);
            this.currentTime = 0;
            if (nextTrack.source === 'yandex' && nextTrack.yandexId) this.yaStart(nextTrack);
            const preloadedEntry = this.preloadedEntry;
            this.preloadedTrackId = null;
            this.preloadedEntry = null;

            nextAudio.volume = this.volume / 100;
            const entry = preloadedEntry ?? await getLocalOverrideEntry(nextTrack.id) ?? await streamCache.get(nextTrack.id);
            this.isCurrentTrackLocal = !!entry?.url.startsWith('file:///');
            this.applyNormalization(entry?.loudness ?? null);
            this.ensureLoudnessFor(nextTrack.id, entry);

            try {
                await nextAudio.play();
                this.initWatchtime(entry ?? {});
                detachAudioSource(prevAudio);

                this.saveState();
                this.notify('state');
                this.prefetchBuffer();
                isSeamless = true;
            } catch (e) {
                console.error('[player] Seamless play failed, falling back', e);
            }
        }

        if (!isSeamless) {
            this.queueIndex = nextIndex;
            await this.playCurrentTrack();
        }
    }

    async prev() {
        if (this.currentTime > 3) { this.activeAudio.currentTime = 0; return; }
        if (this.queueIndex > 0) { this.queueIndex--; await this.playCurrentTrack(); }
    }

    async seek(time: number) {
        const active = this.activeAudio;
        if (active.src) {
            active.currentTime = time;
            this.currentTime = time;
            this._seekedToEnd = this.duration > 0 && time >= this.duration - 2;
            this.updateRPC(true);
            this.notify('tick'); 
        }
    }

    // A-B повтор: отрезок [a, b] в секундах играет по кругу, пока его не снимут или не сменится трек
    loop: { a: number; b: number } | null = null;
    private loopTrackId: string | null = null;
    private loopTimer: ReturnType<typeof setInterval> | undefined;

    setLoop(range: { a: number; b: number } | null) {
        const toggled = !this.loop !== !range;
        this.loop = range;
        if (!toggled) return;
        clearInterval(this.loopTimer);
        this.loopTrackId = range ? this.currentTrack?.id ?? null : null;
        // Тик плеера раз в 600мс: на отрезке в пару секунд перелёт за B был бы слышен
        if (range) this.loopTimer = setInterval(() => {
            if (this.currentTrack?.id !== this.loopTrackId) return this.setLoop(null);
            const audio = this.activeAudio;
            if (this.loop && !audio.paused && audio.currentTime >= this.loop.b) this.seek(this.loop.a);
        }, 50);
        this.notify('state');
    }

    setVolume(vol: number) {
        const newVol = Math.max(0, Math.min(100, vol));
        if (this.volume === newVol) return;
        this.volume = newVol;
        this.audioA.volume = this.volume / 100;
        this.audioB.volume = this.volume / 100;
        if (this.volume > 0) this.lastVolume = this.volume;
        this.saveState();
        this.notify('state');
    }

    toggleMute() {
        if (this.volume > 0) { this.lastVolume = this.volume; this.setVolume(0); }
        else { this.setVolume(this.lastVolume || 80); }
    }

    toggleShuffle() {
        this.shuffle = !this.shuffle;
        if (this.shuffle) {
            this.originalQueue = [...this.queue];
            const shuffled = [...this.queue];
            for (let i = shuffled.length - 1; i > 0; i--) {
                const j = Math.floor(Math.random() * (i + 1));
                [shuffled[i], shuffled[j]] = [shuffled[j], shuffled[i]];
            }
            // Move current track to front so upcoming queue is fully visible
            if (this.currentTrack) {
                const idx = shuffled.findIndex(t => t.id === this.currentTrack!.id);
                if (idx > 0) [shuffled[0], shuffled[idx]] = [shuffled[idx], shuffled[0]];
            }
            this.queue = shuffled;
            this.queueIndex = 0;
        } else {
            this.queue = [...this.originalQueue];
            this.originalQueue = [];
            if (this.currentTrack) {
                const idx = this.queue.findIndex(t => t.id === this.currentTrack!.id);
                this.queueIndex = idx !== -1 ? idx : 0;
            }
        }
        this.saveState();
        this.notify('state');
    }
    toggleRepeat() {
        const modes: Array<'off' | 'all' | 'one'> = ['off', 'all', 'one'];
        this.repeat = modes[(modes.indexOf(this.repeat) + 1) % modes.length];
        this.saveState();
        this.notify('state');
    }
    toggleAutoplay() { this.autoplay = !this.autoplay; this.saveState(); this.notify('state'); }

    // Заменяет весь набор активных источников радио (минимум один — youtube как страховка).
    setActiveSources(sources: TrackSource[]) {
        const clean = Array.from(new Set(sources.length > 0 ? sources : ['youtube'] as TrackSource[]));
        if (clean.length === this.radioSources.length && clean.every(s => this.radioSources.includes(s))) return;
        this.radioSources = clean;
        this.saveState();
        this.notify('state');
        if (this.currentTrack) this.fetchRecommendations(this.currentTrack.id, true);
    }

    // Включает/выключает один источник, не трогая остальные.
    toggleRadioSource(source: TrackSource, enabled: boolean) {
        const set = new Set(this.radioSources);
        if (enabled) set.add(source); else set.delete(source);
        this.setActiveSources(Array.from(set));
    }

    getUpcoming(): YTMTrack[] {
        if (this.queueIndex < 0) return [];
        return this.queue.slice(this.queueIndex + 1);
    }

    async playFromQueue(index: number) {
        if (index < 0 || index >= this.queue.length) return;
        this.queueIndex = index;
        await this.playCurrentTrack();
    }

    async rateCurrentTrack(status: 'LIKE' | 'DISLIKE' | 'INDIFFERENT') {
        if (!this.currentTrack) return;
        // Capture before await — currentTrack may change if user switches tracks
        const track = this.currentTrack;
        const currentStatus = track.likeStatus || 'INDIFFERENT';

        // Route to correct toggle based on desired new status
        // (SoundCloud-маршрутизация лайка — внутри likedManager, общая для плеера/очереди/строк)
        const isDislikeAction = status === 'DISLIKE' || (status === 'INDIFFERENT' && currentStatus === 'DISLIKE');
        const success = isDislikeAction
            ? await likedManager.toggleDislike(track, currentStatus)
            : await likedManager.toggleLike(track, currentStatus);

        if (success) {
            track.likeStatus = status;
            // Only update queue entry if it still belongs to the same track
            if (this.queueIndex >= 0 && this.queue[this.queueIndex]?.id === track.id) {
                this.queue[this.queueIndex].likeStatus = status;
            }
            this.notify('state');
            this.saveState();
        }
    }

    reset() {
        this.playbackId++;
        this.playingYouTubeAlternate = false;
        this.isStreamLoading = false;
        detachAudioSource(this.audioA);
        detachAudioSource(this.audioB);
        
        if (this.audioContext?.state === 'running') this.audioContext.suspend();
        this.currentTrack = null;
        this.queue = []; this.queueIndex = -1;
        this.queueSourceId = null; this.recommendationPlaylistId = null;
        this.recommendations = []; this.isPlaying = false; this.currentTime = 0; this.duration = 0;
        this.activePlayer = 'A';
        this.preloadedTrackId = null;
        this.preloadedEntry = null;
        this.preloadRevision++;

        localStorage.removeItem('ytm-last-track');
        localStorage.removeItem('ytm-queue');
        localStorage.removeItem('ytm-queue-index');
        localStorage.removeItem('ytm-queue-source');
        localStorage.removeItem('ytm-recommendation-id');
        this.notify('state');
    }

    private parseDuration(dur: string): number {
        if (!dur) return 0;
        const parts = dur.split(':').map(Number);
        if (parts.length === 2) return parts[0] * 60 + parts[1];
        if (parts.length === 3) return parts[0] * 3600 + parts[1] * 60 + parts[2];
        return 0;
    }
}

export const player = new PlayerStore();
