import { Capacitor } from '@capacitor/core'
import { Directory, Filesystem } from '@capacitor/filesystem'
import { persisted } from './persisted'
import { t } from '../i18n'
import { getStream, type StreamInfo } from './yt'
import type { Quality } from './quality'
import { getScStream, scTrackId } from './soundcloud'
import { getYandexStream } from './yandex'
import { YANDEX_PREFIX } from './yandexTrack'
import { integratedLufs } from './loudness'
import { downloadTrack, removeDownload } from './offline'
import type { Track } from '../types'

// Замена источника: трек в очереди и весь учёт YouTube (история, watchtime, лайк) остаются за исходным,
// а звук берётся с SoundCloud ("sc:<id>") или из файла с телефона ("file:" + путь в Directory.Data)

export interface Override {
  original: Track
  alt: Track
  savedAt: number
  /** Измеренная громкость замены (файл, SoundCloud) в шкале StreamInfo.loudnessDb; null — не измеряли */
  loudnessDb: number | null
}

const store = persisted<Record<string, Override>>('gm-overrides', {})

/** Префикс файловой замены; за ним в alt.videoId лежит путь относительно Directory.Data */
export const FILE_PREFIX = 'file:'

/** Громкость источника, который не удалось измерить: в шкале YouTube -1 = -8 LUFS, типичный громкий мастер; под цель -7 LUFS это около +1 дБ */
export const LOUDNESS_UNKNOWN = -1

export const getOverride = (videoId: string): Track | undefined => store.get()[videoId]?.alt

// --- замер громкости источника замены
/** 5 минут: декодер держит весь PCM в памяти, это ~100 МБ стерео 44,1 кГц. Длиннее меряем по началу */
const MEASURE_SECONDS = 300
/** потолок на закодированный файл: lossless за 5 минут весит 40+ МБ, ему хватит и начала */
const MEASURE_BYTES = 20 * 1024 * 1024
/** шкала YouTube: loudnessDb = LUFS + 7 (yt.ts, loudness.gainFor, цель -7 LUFS) */
const LUFS_OFFSET = 7

/**
 * Громкость файла в шкале loudnessDb (BS.1770, как ffmpeg ebur128) либо null, если мерить нечем.
 * Декодируем в 44,1 кГц: WebView всё равно декодирует в частоте файла, а пересэмплинг вниз только добавляет
 * вторую копию и занижает замер (8 кГц давали до -1,3 дБ, 16 кГц до -0,8 дБ против ffmpeg).
 */
export async function measureLoudnessDb(file: Blob, seconds: number): Promise<number | null> {
  if (!seconds) return null
  // mp3, flac, webm и m4a с moov в начале режутся по байтам и декодируются кусками; m4a с moov в конце
  // обрезанным не декодируется, такой длинный файл остаётся с ориентиром
  const part = file.slice(0, Math.min(MEASURE_BYTES, file.size * Math.min(1, MEASURE_SECONDS / seconds)))
  try {
    // одноразовый OfflineAudioContext: не трогает контекст воспроизведения и не требует жеста пользователя
    const buf = await new OfflineAudioContext(1, 1, 44100).decodeAudioData(await part.arrayBuffer())
    const lufs = integratedLufs(Array.from({ length: buf.numberOfChannels }, (_, i) => buf.getChannelData(i)), buf.sampleRate)
    return lufs == null ? null : lufs + LUFS_OFFSET
  } catch {
    return null
  }
}

// Замеры SoundCloud за сессию: превью меряет варианты до выбора, выбранный берёт готовое число
const measuring = new Map<string, Promise<number | null>>()
const measured = new Map<string, number>()

const recordOf = (sourceId: string) => Object.values(store.get()).find(o => o.alt.videoId === sourceId)

/** Известная громкость источника замены: из записи или из замера этой сессии */
const sourceLoudnessDb = (sourceId: string) => recordOf(sourceId)?.loudnessDb ?? measured.get(sourceId) ?? null

const get = async (url: string, init?: RequestInit) => {
  const res = await fetch(url, { ...init, signal: AbortSignal.timeout(20_000) })
  if (!res.ok) throw new Error(`HTTP ${res.status}`)
  return res
}

/**
 * HLS склеиваем обратно в файл: сегменты mp3 — просто кадры подряд, у fMP4 впереди init из EXT-X-MAP.
 * Берём только сегменты первых MEASURE_SECONDS, они и пойдут в замер
 */
async function hlsHead(url: string): Promise<Blob> {
  const list = await (await get(url)).text()
  const abs = (u: string) => new URL(u, url).href
  const init = list.match(/#EXT-X-MAP:URI="([^"]+)"/)?.[1]
  const parts: string[] = init ? [abs(init)] : []
  let seconds = 0
  for (const [, len, uri] of list.matchAll(/#EXTINF:([\d.]+)[^\n]*\n([^#\s][^\n]*)/g)) {
    if (seconds >= MEASURE_SECONDS) break
    seconds += Number(len)
    parts.push(abs(uri.trim()))
  }
  return new Blob(await Promise.all(parts.map(async u => (await get(u)).blob())))
}

async function measureSc(id: string, seconds: number): Promise<number | null> {
  const s = await getScStream(id)
  // progressive у SoundCloud — mp3 128 кбит/с, 16 КБ на секунду: качаем только то, что пойдёт в замер
  const file = s.url.includes('.m3u8') ? await hlsHead(s.url) : await (await get(s.url, { headers: { Range: `bytes=0-${MEASURE_SECONDS * 16_000}` } })).blob()
  return measureLoudnessDb(file, Math.min(seconds, MEASURE_SECONDS))
}

/**
 * Громкость варианта замены. У YouTube своя в потоке (null здесь), у файла измерена при сохранении,
 * SoundCloud меряем: до 5 минут mp3 (4,8 МБ), 2-5 с на эмуляторе, одна загрузка на источник за сессию.
 * Результат пишется в запись замены, поэтому плеер и скачивание дальше берут готовое.
 */
export function measureSource(alt: Track): Promise<number | null> {
  const id = alt.videoId
  const known = sourceLoudnessDb(id)
  const sc = scTrackId(id)
  if (known != null || !sc) return Promise.resolve(known)
  let p = measuring.get(id)
  if (!p) {
    p = measureSc(sc, alt.duration).catch(() => null).then(db => {
      if (db != null) remember(id, db)
      return db
    })
    measuring.set(id, p)
  }
  return p
}

function remember(sourceId: string, db: number) {
  measured.set(sourceId, db)
  const all = store.get()
  const stale = Object.keys(all).filter(k => all[k].alt.videoId === sourceId && all[k].loudnessDb == null)
  if (stale.length) store.set({ ...all, ...Object.fromEntries(stale.map(k => [k, { ...all[k], loudnessDb: db }])) })
}

// --- файловая замена
/** Разбор file-идентификатора замены: путь для удаления и абсолютный URI для проигрывания, если он уже есть */
function parseFile(id: string | undefined): { path: string; uri?: string } | undefined {
  if (!id?.startsWith(FILE_PREFIX)) return
  // записи из прежних запусков хранили абсолютный file://: проигрыванию он годится, удалению нужен путь
  if (id.startsWith('file://')) {
    const cut = id.indexOf('/files/')
    return cut < 0 ? undefined : { path: id.slice(cut + 7), uri: id }
  }
  return { path: id.slice(FILE_PREFIX.length) }
}

// convertFileSrc понимает только абсолютный путь, а Filesystem.getUri асинхронен, поэтому URI копим
// в памяти: saveFile отдаёт его сразу, для записей из прежних запусков запрашиваем один раз при старте
const uris = new Map<string, string>()
const pending = new Set<string>()

function warm(path: string) {
  if (pending.has(path)) return
  pending.add(path)
  Filesystem.getUri({ path, directory: Directory.Data })
    .then(r => { uris.set(path, r.uri); pending.delete(path) })
    .catch(() => pending.delete(path))
}

function uriOf(file: { path: string; uri?: string }): string | undefined {
  if (file.uri) return file.uri
  if (!uris.has(file.path)) warm(file.path)
  return uris.get(file.path)
}

/** URI из saveFile: сразу в кэш, чтобы localStream (он синхронный) увидел файл сразу после сохранения */
export function rememberUri(path: string, uri: string) {
  uris.set(path, uri)
}

const fileOf = (videoId: string) => parseFile(getOverride(videoId)?.videoId)

/** Трек заменён файлом с телефона, а не ссылкой на SoundCloud */
export const isFileOverride = (videoId: string) => !!fileOf(videoId)

/** Локальный поток: YouTube-учёта у замены нет, громкость задаёт вызывающий */
export function fileStream(url: string, loudnessDb: number | null): StreamInfo {
  return { url, loudnessDb, expires: Infinity, liked: null, markWatched: async () => {} }
}

/** Поток файла-замены по исходному videoId; null, если замены нет или URI ещё не прогрет */
export function overrideStream(videoId: string): StreamInfo | null {
  const file = fileOf(videoId)
  const uri = file && uriOf(file)
  if (!uri) return null
  return fileStream(Capacitor.convertFileSrc(uri), store.get()[videoId]?.loudnessDb ?? LOUDNESS_UNKNOWN)
}

/**
 * Поток по id источника: файл-замена с диска, остальное из сети. Громкость у каждого своя: YouTube-видео
 * несёт loudness_db в ответе плеера, у файла и SoundCloud она измеренная, пока замера нет — ориентир.
 * quality касается YouTube и Яндекса: у файла и SoundCloud выбора нет
 */
export async function streamOf(id: string, quality: Quality = 'high'): Promise<StreamInfo> {
  const file = parseFile(id)
  if (file) {
    const uri = uriOf(file)
    if (!uri) throw new Error(t('Override file is not available'))
    return fileStream(Capacitor.convertFileSrc(uri), sourceLoudnessDb(id) ?? LOUDNESS_UNKNOWN)
  }
  if (id.startsWith(YANDEX_PREFIX)) return getYandexStream(id.slice(YANDEX_PREFIX.length), quality)
  const sc = scTrackId(id)
  if (!sc) return getStream(id, quality)
  const s = await getScStream(sc)
  const known = sourceLoudnessDb(id)
  if (known != null) return { ...s, loudnessDb: known }
  // замена из прежних версий, не измеренная при выборе: этот запуск играет с ориентиром, следующий уже с замером
  const record = recordOf(id)
  if (record) measureSource(record.alt)
  return s
}

function dropFile(videoId: string) {
  const file = fileOf(videoId)
  if (file) Filesystem.deleteFile({ path: file.path, directory: Directory.Data }).catch(() => {})
}

/**
 * Скачанная копия принадлежит прежнему источнику: запись о ней уходит сразу (плеер не успеет её увидеть),
 * а трек перекачивается уже с нового
 */
function redownload(original: Track) {
  removeDownload(original.videoId).then(had => { if (had) return downloadTrack(original) }).catch(() => {})
}

/** Поставить замену; loudnessDb — замер (measureLoudnessDb у файла, measureSource у SoundCloud) */
export function setOverride(original: Track, alt: Track, loudnessDb: number | null = null) {
  if (getOverride(original.videoId)?.videoId === alt.videoId) return
  dropFile(original.videoId)
  store.set({ ...store.get(), [original.videoId]: { original, alt, savedAt: Date.now(), loudnessDb: loudnessDb ?? sourceLoudnessDb(alt.videoId) } })
  redownload(original)
}

export function removeOverride(videoId: string) {
  const record = store.get()[videoId]
  if (!record) return
  dropFile(videoId)
  const { [videoId]: _, ...rest } = store.get()
  store.set(rest)
  redownload(record.original)
}

/** Замены, новые сверху */
export function useOverrides(): Override[] {
  const all = store.use(v => v)
  return Object.values(all).sort((a, b) => b.savedAt - a.savedAt)
}

export const useOverride = (videoId: string) => store.use(v => v[videoId]?.alt)

// файловые замены из прежних запусков лежат в localStorage, а URI для них в памяти ещё нет:
// прогреваем до того, как до них дойдёт воспроизведение
for (const videoId in store.get()) overrideStream(videoId)