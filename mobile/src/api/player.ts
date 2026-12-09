import { useSyncExternalStore } from 'react'
import { MediaSession } from '@capgo/capacitor-media-session'
import { App as CapApp } from '@capacitor/app'
import { getTracking, warmPoToken, type StreamInfo } from './yt'
import type Hls from 'hls.js'
import { dislike, getLastPlayed } from './music'
import { emitLikeMutation, getPlaylistQueue, getRadio, isLiked, isTrackLiked, loadLiked, onLikeMutation, searchIn, setLike, setLikedLocal } from './source'
import { createStreamLikeTracker } from './likeSync'
import { mixRadio, pickMatch } from './matching'
import { listenTick, pauseListen } from './history'
import { flushWatchtime, startWatchtime, tickWatchtime } from './watchtime'
import { localStream } from './offline'
import { getOverride, measureSource, streamOf } from './overrides'
import { gainFor } from './loudness'
import { createPair, elementFor, setLevel, type Pair } from './audio-graph'
import { settings, type RadioSource } from './settings'
import { yandexAccount } from './yandex'
import { endType, fromOfStation, isYandexId, stationOfSource } from './yandexTrack'
import { playAudio, rotorFeedback, stationPage } from './yandexWave'
import { effectiveQuality, type Connection, type Quality } from './quality'
import { sliceQueueForStorage } from '../utils/virtualList'
// tr: имя t здесь повсюду занято треком
import { t as tr } from '../i18n'
import type { Page, Track } from '../types'

export type Repeat = 'off' | 'all' | 'one'

export interface PlayerState {
  queue: Track[]
  index: number
  playing: boolean
  loading: boolean
  error: string | null
  shuffle: boolean
  repeat: Repeat
  liked: boolean | null
  /** кто запустил очередь: 'wave' у «Моей волны» */
  source: string | null
  /** когда выключится звук, null если таймер не задан; намеренно не персистится */
  sleepAt: number | null
  /** пауза в конце трека: флаг, а не минуты, поэтому перемотка его не сдвигает; не персистится */
  stopAtTrackEnd: boolean
  /** A-B повтор: отрезок в секундах играет по кругу, снимается вручную или сменой трека; не персистится */
  abLoop: { a: number; b: number } | null
  /** текущий трек подставлен из истории аккаунта (adoptLastPlayed) и ещё не запускался; не персистится */
  fromElsewhere: boolean
}

const SAVED = 'gm-player'
const saved = (() => { try { return JSON.parse(localStorage.getItem(SAVED) || '{}') } catch { return {} } })()

let state: PlayerState = {
  queue: saved.queue ?? [],
  index: saved.index ?? 0,
  playing: false,
  loading: false,
  error: null,
  shuffle: saved.shuffle ?? false,
  repeat: saved.repeat ?? 'off',
  liked: null,
  source: saved.source ?? null,
  sleepAt: null,
  stopAtTrackEnd: false,
  abLoop: null,
  fromElsewhere: false,
}

const listeners = new Set<() => void>()
let persistTimer: ReturnType<typeof setTimeout> | null = null
let persistDirty = false

function flushPersistedState() {
  if (!persistDirty) return
  persistDirty = false
  if (persistTimer) {
    clearTimeout(persistTimer)
    persistTimer = null
  }
  const { queue, index, shuffle, repeat, source } = state
  const compact = sliceQueueForStorage(queue, index)
  try {
    localStorage.setItem(SAVED, JSON.stringify({ queue: compact.queue, index: compact.index, shuffle, repeat, source }))
  } catch { /* квота */ }
}

function schedulePersistState() {
  persistDirty = true
  if (persistTimer) return
  persistTimer = setTimeout(() => {
    persistTimer = null
    flushPersistedState()
  }, 400)
}

if (typeof window !== 'undefined') {
  window.addEventListener('pagehide', flushPersistedState)
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') flushPersistedState()
  })
}

function set(patch: Partial<PlayerState>) {
  if ('liked' in patch && patch.liked !== state.liked) setNotificationLike(patch.liked ?? null)
  if (patch.repeat && patch.repeat !== state.repeat) setNotificationRepeat(patch.repeat)
  state = { ...state, ...patch }
  listeners.forEach(l => l())
  if ('queue' in patch || 'index' in patch || 'shuffle' in patch || 'repeat' in patch) {
    schedulePersistState()
  }
}
const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } }

export function usePlayer(): PlayerState {
  return useSyncExternalStore(subscribe, () => state)
}

/** Точечная подписка на часть PlayerState (сравнение Object.is): не перерисовывает список при чужих изменениях */
export function usePlayerSelector<T>(selector: (s: PlayerState) => T): T {
  return useSyncExternalStore(subscribe, () => selector(state))
}

// nav.ts импортирует player.ts, поэтому обратная ссылка на NavContext создала бы цикл: сообщения плеера
// идут через этот канал, UI подписывается снаружи (App.tsx: useEffect(() => onToast(setToast), []))
const toasts = new Set<(message: string) => void>()
export function onToast(cb: (message: string) => void) {
  toasts.add(cb)
  return () => { toasts.delete(cb) }
}
const notify = (message: string) => toasts.forEach(cb => cb(message))

export const current = () => state.queue[state.index] as Track | undefined

// --- аудио

// Два элемента: YouTube в обычном, остальное в графе с усилением (audio-graph.ts). audio — живая привязка ES-модуля
// на активный: load() переключает его под ссылку трека, импортёры видят новый без повторного импорта
const pair = createPair()
export let audio = pair[0]

/**
 * Событие активного элемента. Слушаем оба: элемент меняется на каждом треке, а переподписка раскидала бы
 * условия по коду. Отголоски неактивного (pause при переключении, emptied при сбросе) плеера не касаются
 */
function on(type: string, fn: () => void) {
  for (const el of pair) el.addEventListener(type, e => { if (e.target === audio) fn() })
}

/**
 * Подписка на позицию элементов пары. seeking нужен: currentTime уже стоит на цели, а timeupdate придёт только
 * с seeked, когда догрузятся данные; без него полоса после отпускания пальца отскакивала на прежнюю позицию
 */
export function progressSubscription(p: Pair) {
  const events = ['timeupdate', 'durationchange', 'seeking']
  return (l: () => void) => {
    for (const el of p) for (const e of events) el.addEventListener(e, l)
    return () => { for (const el of p) for (const e of events) el.removeEventListener(e, l) }
  }
}

// Прогресс обновляется часто, поэтому отдельная подписка, чтобы не перерисовывать списки
const subscribeProgress = progressSubscription(pair)
export function useProgress(): { time: number; duration: number } {
  const time = useSyncExternalStore(
    subscribeProgress,
    () => Math.floor(audio.currentTime * 4) / 4,
  )
  return { time, duration: Number.isFinite(audio.duration) ? audio.duration : current()?.duration ?? 0 }
}

// Нормализация: gainFor даёт коэффициент к уровню YouTube Music (-7 LUFS), а loudnessDb приходит из StreamInfo (у YouTube он свой,
// у SoundCloud и файлов замер overrides.measureSource). YouTube играет в обычном элементе и может только
// приглушаться (потолок audio.volume = 1), остальное идёт через GainNode и усиливается до +6 дБ (audio-graph.ts)
let norm = 1
let loudnessDb: number | null = null
function applyNormalization() {
  norm = gainFor(settings.get().normalize ? loudnessDb : null)
  applyVolume()
}

// Плавные переходы: множитель пользовательской громкости. Нарастание/затухание считаются от позиции,
// а не копятся рампой, поэтому пауза, перемотка и повтор не оставляют громкость на нуле.
const FADE = 1
// ручное затухание перед сменой трека (next/prev/тап по очереди)
let out = 1
function applyVolume() {
  let fade = 1
  if (settings.get().crossfade) {
    const left = audio.duration - audio.currentTime
    fade = Math.min(1, audio.currentTime / FADE, Number.isFinite(left) ? left / FADE : 1)
  }
  setLevel(audio, Math.min(fade, out) * norm)
}

function fadeOut(ms = 300): Promise<void> {
  if (!settings.get().crossfade || audio.paused) return Promise.resolve()
  const from = out
  const start = performance.now()
  return new Promise(done => {
    const id = setInterval(() => {
      out = Math.max(0, from * (1 - (performance.now() - start) / ms))
      applyVolume()
      if (!out || audio.paused) { clearInterval(id); done() }
    }, 16)
  })
}

// Network Information API: в lib.dom его нет, в WebView Android есть
const connection = (navigator as Navigator & { connection?: Connection & EventTarget }).connection
export const streamQuality = () => effectiveQuality(settings.get().quality, connection)

// ключ id + качество: после выключения low закэшированная low-ссылка не должна вернуться
const streams = new Map<string, Promise<StreamInfo>>()
const likeTracker = createStreamLikeTracker()

function patchCachedStreams(videoId: string, liked: boolean) {
  const ids = new Set([videoId])
  const overrideId = getOverride(videoId)?.videoId
  if (overrideId) ids.add(overrideId)
  for (const [key, promise] of streams) {
    const keyId = key.slice(0, key.lastIndexOf(':'))
    if (ids.has(keyId)) {
      promise.then(s => likeTracker.patchResolvedStream(s, liked), () => {})
    }
  }
}

onLikeMutation((videoId, liked) => {
  likeTracker.recordMutation(videoId, liked)
  patchCachedStreams(videoId, liked)
  if (current()?.videoId === videoId && state.liked !== liked) {
    set({ liked })
  }
})

async function resolve(t: Track, fresh = false): Promise<StreamInfo> {
  const local = localStream(t.videoId)
  if (local) return local
  if (!navigator.onLine) throw new Error(tr("You're offline, only downloaded tracks play"))
  // с заменой источника звук и громкость берутся у замены, в очереди остается исходный трек
  const id = getOverride(t.videoId)?.videoId ?? t.videoId
  const quality = streamQuality()
  const key = `${id}:${quality}`
  const cached = streams.get(key)
  if (cached && !fresh) {
    const s = await cached.catch(() => null)
    if (s && s.expires > Date.now()) return s
  }
  const startedVer = likeTracker.versionOf(t.videoId)
  const p = streamOf(id, quality).then(s => {
    const resolved = likeTracker.resolveIncomingLike(t.videoId, startedVer, s.liked)
    if (resolved.stale) {
      s.liked = resolved.liked
    } else if (resolved.liked != null) {
      // Обновляем множество лайков сразу при любом прогреве (adoptLastPlayed, prepareNext, старт)
      setLikedLocal(t.videoId, resolved.liked)
      if (current()?.videoId === t.videoId && state.liked !== resolved.liked) {
        likeSeen = true
        set({ liked: resolved.liked })
      }
    }
    return s
  })
  streams.set(key, p)
  p.catch(() => streams.delete(key))
  return p
}

/**
 * Соединение с googlevideo следующего трека открываем заранее крошечным запросом: иначе старт по «далее» ждёт
 * DNS, TCP и TLS к новому хосту (на мобильной сети сотни миллисекунд). Сокет остаётся в пуле на минуты.
 * credentials: 'include' обязателен: <audio> берёт сокеты из пула с куками, анонимный ему не подойдёт
 */
function warmConnection(s: StreamInfo) {
  if (s.url.includes('.googlevideo.com/')) fetch(s.url + '&range=0-0', { mode: 'no-cors', credentials: 'include' }).then(r => r.arrayBuffer()).catch(() => {})
}

/** Ссылка и соединение следующего трека заранее. Сокет живёт около полутора минут, поэтому ещё раз под конец трека */
const WARM_BEFORE_END = 30
let preparedFor = -1
function prepareNext(nearEnd = false) {
  // пока грузится новый трек, в элементе ещё прежний, и его конец к новому отношения не имеет
  if (nearEnd && (preparedFor === loadToken || !loadedId || !(audio.duration - audio.currentTime < WARM_BEFORE_END))) return
  if (nearEnd) preparedFor = loadToken
  const t = state.queue[state.index + 1]
  if (t) resolve(t).then(warmConnection, () => {})
}

// HLS (часть треков SoundCloud) WebView в <audio> не играет (PIPELINE_ERROR_EXTERNAL_RENDERER_FAILED), гоним через hls.js в MSE
// hls.js держит MediaSource и слушатели, поэтому старая цепочка рвётся при смене источника, иначе WebView течёт
const hlsOf = new WeakMap<HTMLMediaElement, Hls>()

/** Источник произвольного элемента: превью и основной плеер ходят одним путём */
export async function sourceInto(element: HTMLMediaElement, url: string, startAt = 0): Promise<void> {
  releaseSource(element)
  if (!url.includes('.m3u8')) {
    element.src = url
    if (startAt) element.currentTime = startAt
    return
  }
  const HlsJs = (await import('hls.js')).default
  const hls = new HlsJs({ startPosition: startAt || -1 })
  hlsOf.set(element, hls)
  // фатальная ошибка hls.js идёт в общий обработчик: перерезолв ссылки и продолжение с того же места
  hls.on(HlsJs.Events.ERROR, (_, d) => { if (d.fatal) element.dispatchEvent(new Event('error')) })
  hls.loadSource(url)
  hls.attachMedia(element)
}

/** Элемент пары под ссылку; у второго источник снимается, чтобы hls.js и буфер не висели без дела */
export function pickElement(p: Pair, url: string): HTMLAudioElement {
  const element = elementFor(p, url)
  for (const el of p) if (el !== element && el.getAttribute('src')) { el.pause(); releaseSource(el) }
  return element
}

/** Сброс источника элемента: hls.js держит MediaSource и слушатели, без destroy() WebView течёт */
export function releaseSource(element: HTMLMediaElement) {
  hlsOf.get(element)?.destroy()
  hlsOf.delete(element)
  element.removeAttribute('src')
  element.load()
}

let loadToken = 0
let failures = 0
/** чей источник сейчас в элементе: от чужого трека ошибку лечить нельзя */
let loadedId = ''
/** до какого времени жива ссылка в элементе (StreamInfo.expires): у файла Infinity */
let loadedExpires = Infinity
/** с каким качеством резолвилась ссылка в элементе (важно только для YouTube) */
let loadedQuality: Quality = 'high'
/** статус лайка с сервера уже приходил: аккаунт есть. У гостя не приходит никогда */
let likeSeen = false
let listenRun = 0
/** что и с какой позиции грузил последний load(): пауза посреди перезагрузки (качество, протухшая ссылка) сбрасывает
 *  источник, и play() продолжает отсюда, а не с нуля */
let lastLoad = { id: '', at: 0 }

/** Сердце трека до ответа сервера: учитываем кэш, наблюденные YT-лайки и track.liked; в офлайне/Яндексе не блокируем кнопку */
const likeOf = (t: Track): boolean | null => {
  if (isTrackLiked(t)) return true
  if (isYandexId(t.videoId) || !navigator.onLine) return false
  return null
}

async function load(index: number, autoplay = true, startAt = 0, fresh = false) {
  const t = state.queue[index]
  if (!t) return
  const token = ++loadToken
  lastLoad = { id: t.videoId, at: startAt }
  // новый запуск трека для статистики; перерезолв ссылки посреди трека (startAt) продолжает прежний
  if (!startAt) { listenRun++; yaFinish('skip') }
  // лайкнутый по спискам трек сразу с сердцем; «нет» по ним не известно (там только первая страница лайков), это решит сервер
  // до set(): он шлёт в шторку позицию, а пока чужой трек в элементе, она была бы от прежнего трека
  loadedId = ''
  // перерезолв того же трека (startAt) отрезок сохраняет
  set({ index, loading: true, error: null, liked: likeOf(t), playing: false, fromElsewhere: false, ...(startAt ? {} : { abLoop: null }) })
  // хвост очереди зависит только от очереди: не ждём потока, иначе при битом треке радио не придёт вовсе
  extendWithRadio()
  updateSession(t)
  // множество лайков Яндекса могло ещё не загрузиться (трек восстановлен после перезапуска)
  if (isYandexId(t.videoId)) loadLiked().then(() => { if (token === loadToken) set({ liked: isLiked(t.videoId) }) })
  // ссылка резолвится, пока затухает прежний трек; resolve берет это же качество синхронно
  const likeVer = likeTracker.versionOf(t.videoId)
  const quality = streamQuality()
  const stream = resolve(t, fresh)
  stream.catch(() => {})
  // звук не с YouTube (замена или скачанный): YouTube все равно учитывает исходный трек, учет грузится параллельно
  const tracking = navigator.onLine && !isYandexId(t.videoId) && (getOverride(t.videoId) || localStream(t.videoId)) ? getTracking(t.videoId).catch(() => null) : null
  // статус лайка приходит со ссылкой, не ждем старта звука; у заготовленного следующего трека он есть сразу
  Promise.resolve(tracking ?? stream).then(tr => {
    if (token !== loadToken) return
    const { liked } = likeTracker.resolveIncomingLike(t.videoId, likeVer, tr ? tr.liked : null)
    if (liked == null) {
      // Если сервер не прислал LikeButton или трекинг не удался, не оставляем кнопку сердца навечно заблокированной
      if (state.liked == null) set({ liked: isTrackLiked(t) })
      return
    }
    likeSeen = true
    set({ liked })
    // строки списков берут сердечко из общего множества: без этого оно гаснет, когда трек перестал играть
    setLikedLocal(t.videoId, liked)
  }, () => {
    if (token === loadToken && state.liked == null) set({ liked: isTrackLiked(t) })
  })
  await fadeOut()
  if (token !== loadToken) return
  // учёт нового трека может прийти позже старта: хвост прежнего отправляем сейчас, чтобы он не ушёл с новыми позициями
  flushWatchtime(audio.currentTime, 'paused')
  startWatchtime(undefined, 0)
  audio.pause()
  out = 1
  // громкость прежнего трека снимаем сразу: пока грузим, звука нет, и следующий источник не должен играть в чужую нормализацию
  loudnessDb = null
  applyNormalization()
  try {
    const s = await stream
    if (token !== loadToken) return
    audio = pickElement(pair, s.url)
    await sourceInto(audio, s.url, startAt)
    if (token !== loadToken) return
    loadedId = t.videoId
    loadedExpires = s.expires
    loadedQuality = quality
    loudnessDb = s.loudnessDb
    applyNormalization()
    // SoundCloud без замера стартует с ориентиром, замер (пара секунд) подправляет громкость на ходу
    const source = getOverride(t.videoId)
    if (source && !localStream(t.videoId)) measureSource(source).then(db => {
      if (db == null || token !== loadToken || db === loudnessDb) return
      loudnessDb = db
      applyNormalization()
    })
    if (autoplay) await audio.play()
    if (token !== loadToken) return
    failures = 0
    set({ loading: false })
    yaStart(t)
    // качество сменили, пока трек грузился со старым. Сеть, которая ещё не устоялась, решит таймер (NET_SETTLE_MS)
    if (!netTimer) syncQuality()
    Promise.resolve(tracking ?? s).then(tr => {
      if (!tr || token !== loadToken) return
      tr.markWatched().catch(() => {})
      startWatchtime(tr.watchtime, t.duration)
    })
    warmPoToken()
    prepareNext()
  } catch (e: any) {
    if (token !== loadToken) return
    const error = e?.message ?? String(e)
    if (autoplay) skipBroken(index, error)
    else set({ loading: false, error })
  }
}

// --- отчёты Яндекса: одна сессия на трек, от старта до смены трека

let yaSession: { id: string; albumId?: string; station: string | null; duration: number } | null = null

function yaStart(t: Track) {
  // тот же трек перезагружен (истёкшая ссылка, смена качества): прослушивание продолжается, второго trackStarted не шлём
  if (!isYandexId(t.videoId) || yaSession?.id === t.videoId.slice(3)) return
  const station = stationOfSource(state.source)
  yaSession = { id: t.videoId.slice(3), albumId: t.albumId?.slice(3), station, duration: t.duration }
  if (station) rotorFeedback(station, 'trackStarted', yaSession.id)
}

/** Закрывает прослушивание: вызывается в начале load() нового трека, пока в элементе ещё старый (позиция его) */
function yaFinish(reason: 'skip' | 'trackFinished') {
  const s = yaSession
  if (!s) return
  yaSession = null
  const played = Math.min(audio.currentTime, s.duration || audio.currentTime)
  if (s.station) rotorFeedback(s.station, endType(played, s.duration, reason), s.id, played)
  playAudio({ trackId: s.id, albumId: s.albumId, from: s.station ? fromOfStation(s.station) : 'mobile-android', durationSeconds: s.duration, playedSeconds: played })
}

/** Битый трек пропускаем, но не крутимся по кругу на мёртвой сети; без сети сразу к ближайшему скачанному */
function skipBroken(index: number, error: string) {
  // из детектора зависания зовём, пока load() ещё ждёт play(): новый токен не даст ему заиграть поверх
  const token = ++loadToken
  audio.pause()
  set({ loading: false, playing: false, error })
  const skip = navigator.onLine ? index + 1 : state.queue.findIndex((q, j) => j > index && localStream(q.videoId))
  if (++failures < 3 && skip > index && skip < state.queue.length) setTimeout(() => token === loadToken && load(skip), 1500)
}

let radio: Promise<void> | null = null
// растёт на каждой новой очереди: радио прежней очереди, пришедшее позже, в новую не дописывается
let queueGen = 0
// следующая страница плейлиста, из которого собрана очередь: пока она есть, хвост дотягивается ею, а не радио
let more: Page<Track>['next'] | null = null
// исходный порядок до shuffle, чтобы выключение вернуло его
let unshuffled: Track[] | null = null

function shuffled<T>(list: T[]): T[] {
  const a = [...list]
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]]
  }
  return a
}

const sourceOf = (t: Track): RadioSource => (isYandexId(t.videoId) ? 'yandex' : 'youtube')

/** Радио источника от затравки: чужую затравку сначала находим поиском «артист название» в этом источнике */
async function radioOf(source: RadioSource, seed: Track): Promise<Track[]> {
  if (sourceOf(seed) === source) return getRadio(seed.videoId)
  const found = await searchIn(source, `${seed.artist} ${seed.title}`)
  const match = pickMatch(seed, found.flatMap(i => (i.track ? [i.track] : [])))
  return match ? getRadio(match.videoId) : []
}

/** Хвост очереди из выбранных источников (по умолчанию из источника затравки); упавший источник другой не ломает */
async function mixedRadio(seed: Track): Promise<Track[]> {
  const chosen = settings.get().radioSources.filter(s => s === 'youtube' || yandexAccount.get().token)
  const sources = chosen.length ? chosen : [sourceOf(seed)]
  const lists = await Promise.all(sources.map(s => radioOf(s, seed).catch(() => [])))
  return mixRadio(lists, state.queue)
}

/** Промис идущей дозагрузки: next() на хвосте очереди ждёт его, а не проскакивает мимо */
function extendWithRadio(): Promise<void> {
  // повтор не мешает дозагрузке: при 'all'/'one' очередь всё равно кончится и радио её наполнит
  if (radio) return radio
  if (state.queue.length - state.index > 2) return Promise.resolve()
  const seed = state.queue[state.queue.length - 1]
  if (!seed) return Promise.resolve()
  const gen = queueGen
  radio = (async () => {
    try {
      // очередь станции Яндекса продолжается ею же (в том числе после перезапуска, когда more уже нет), остальное радио от затравки
      const station = isYandexId(seed.videoId) ? stationOfSource(state.source) : null
      // станция Яндекса продолжает саму себя и radioSources игнорирует
      const page = more ? await more() : station ? await stationPage(station, seed.videoId.slice(3)) : { items: await mixedRadio(seed), next: null }
      if (gen !== queueGen) return
      more = page.next ?? null
      const have = new Set(state.queue.map(t => t.videoId))
      const fresh = page.items.filter(t => !have.has(t.videoId))
      if (!fresh.length) return
      if (unshuffled) unshuffled = [...unshuffled, ...fresh]
      set({ queue: [...state.queue, ...(state.shuffle ? shuffled(fresh) : fresh)] })
    } catch { /* радио не критично */ }
  })().finally(() => {
    radio = null
    // пока ждали радио прежней очереди, запустили новую: её хвост ещё не дотянут
    if (gen !== queueGen) extendWithRadio()
  })
  return radio
}

// --- публичные действия

/** next: продолжение плейлиста, очередь дотянет его сама, когда подойдёт к концу */
export function playList(tracks: Track[], start = 0, source: string | null = null, next?: Page<Track>['next']) {
  queueGen++
  more = next ?? null
  unshuffled = null
  if (state.shuffle && tracks.length > 1) {
    unshuffled = tracks
    tracks = [tracks[start], ...shuffled(tracks.filter((_, i) => i !== start))]
    start = 0
  }
  set({ queue: tracks, source })
  const station = stationOfSource(source)
  if (station) rotorFeedback(station, 'radioStarted')
  load(start)
}

/** Сменить хвост очереди после текущего трека (настройки волны поменялись): сам трек играет дальше */
export function replaceUpcoming(tracks: Track[], next?: Page<Track>['next']) {
  queueGen++
  more = next ?? null
  unshuffled = null
  const kept = state.queue.slice(0, state.index + 1)
  const have = new Set(kept.map(t => t.videoId))
  set({ queue: [...kept, ...tracks.filter(t => !have.has(t.videoId))] })
}

/** Альбом или плейлист целиком. Недогруженный плейлист перемешивает YouTube: локально перемешался бы только загруженный кусок */
export async function playCollection(id: string, page: Page<Track>, shuffle: boolean, start = 0) {
  if (shuffle && page.next) {
    const q = await getPlaylistQueue(id, true).catch(() => null)
    if (q?.items.length) page = q
  }
  if (!page.items.length) return
  setShuffle(shuffle)
  playList(page.items, shuffle ? Math.floor(Math.random() * page.items.length) : start, null, page.next)
}

export function playTrack(t: Track) {
  playList([t])
}

export function playNext(t: Track | Track[]) {
  const q = [...state.queue]
  q.splice(state.index + 1, 0, ...[t].flat())
  set({ queue: q })
}

export function addToQueue(t: Track | Track[]) {
  set({ queue: [...state.queue, ...[t].flat()] })
}

const LAST_PLAYED = 'gm-last-played'

/**
 * Последний трек из истории аккаунта, сыгранный не здесь (десктоп, браузер), встаёт текущим сразу за локальным:
 * без звука и без загрузки. «Назад» возвращает локальный трек, «далее» продолжает очередь
 */
export async function adoptLastPlayed() {
  if (!audio.paused || state.loading) return
  const top = await getLastPlayed().catch(() => null)
  // пока шёл запрос, трек могли запустить
  if (!top || !audio.paused || state.loading) return
  const seen = localStorage.getItem(LAST_PLAYED)
  try { localStorage.setItem(LAST_PLAYED, top.videoId) } catch { /* квота */ }
  // seen: история с прошлой проверки не менялась, а пользователь вернулся к своему треку; второй раз не подставляем.
  // Трек из своей же очереди: история отстала на трек-другой, и верхний в ней сыгран здесь, а не в другом приложении
  if (top.videoId === seen || state.queue.some(q => q.videoId === top.videoId)) return
  // отложенный пропуск битого трека (skipBroken) подставленный трек не перебивает
  loadToken++
  // в элементе мог остаться прежний трек на паузе: play продолжил бы его звук под новым названием.
  // Без источника play грузит текущий трек с начала
  releaseSource(audio)
  loadedId = ''
  const queue = [...state.queue]
  const index = queue.length ? state.index + 1 : 0
  queue.splice(index, 0, top)
  updateSession(top)
  // позиция в шторке осталась от прежнего трека, а syncPosition без загруженного источника молчит
  if (top.duration) MediaSession.setPositionState({ duration: top.duration, position: 0, playbackRate: 1 }).catch(() => {})
  set({ queue, index, error: null, liked: likeOf(top), abLoop: null, fromElsewhere: true })
  // прогрев на старте (setTimeout ниже) достался прежнему треку, а первый тап «play» запустит этот
  if (navigator.onLine) resolve(top).then(warmConnection, () => {})
}

export function removeAt(i: number) {
  if (i === state.index) return
  const q = state.queue.filter((_, j) => j !== i)
  set({ queue: q, index: i < state.index ? state.index - 1 : state.index })
}

export function moveInQueue(from: number, to: number) {
  if (from === to) return
  const q = [...state.queue]
  const [t] = q.splice(from, 1)
  q.splice(to, 0, t)
  // текущий трек остаётся текущим, где бы он ни оказался
  const cur = state.index
  const index = from === cur ? to : from < cur && to >= cur ? cur - 1 : from > cur && to <= cur ? cur + 1 : cur
  set({ queue: q, index })
}

export const jump = (i: number) => load(i)

export async function next() {
  const { index, queue, repeat } = state
  if (index + 1 < queue.length) return load(index + 1)
  if (repeat === 'all') return load(0)
  await extendWithRadio()
  if (index + 1 < state.queue.length) load(index + 1)
}

export function prev() {
  if (audio.currentTime > 3 || state.index === 0) fadeOut().then(() => { audio.currentTime = 0; out = 1 })
  else load(state.index - 1)
}

/**
 * Продолжить с паузы: один путь у кнопки, шторки и превью. Протухшую ссылку play() элемента не оживит, а ждать
 * детектора зависания нельзя: в фоне без звука таймеры душат, и из шторки трек так и молчал
 */
export function play() {
  const t = current()
  // трек ещё грузится: load() заиграет сам, а в элементе пока прежний трек с чужой позицией
  if (!t || state.loading) return
  if (!audio.src || loadedId !== t.videoId) return load(state.index, true, lastLoad.id === t.videoId ? lastLoad.at : 0)
  // без сети новую ссылку не взять: пусть доигрывает то, что в буфере
  if (loadedExpires <= Date.now() && navigator.onLine) return load(state.index, true, audio.currentTime)
  audio.play().catch(() => {})
}

/** Пауза у кнопки, шторки, таймера сна и отключения наушников */
export function pause() {
  // трек ещё грузится: load() сам запустил бы play() уже после паузы, а пауза отклонила бы его play() и
  // увела в пропуск битого трека. Загрузку гасим, источник сбрасываем, чтобы play потом грузил текущий трек
  if (state.loading) {
    loadToken++
    releaseSource(audio)
    set({ loading: false })
  }
  if (!audio.paused) return audio.pause()
  // элемент уже стоит (система заглушила звук сама), события pause не будет: доводим паузу вручную
  onPaused()
}

export function toggle() {
  if (audio.paused) play()
  else pause()
}

export function seek(t: number) {
  audio.currentTime = t
}

const AB_LENGTH = 30
const AB_MIN = 2
let abTimer: ReturnType<typeof setInterval> | undefined

/** Отрезок в пределах [0, d] не короче AB_MIN. Если края сошлись ближе, двигается край, противоположный keep:
 *  тянут A за B, и B остаётся на месте */
export function clampLoop(a: number, b: number, d: number, keep: 'a' | 'b' = 'a') {
  const min = Math.min(AB_MIN, d)
  a = Math.max(0, Math.min(a, d - min))
  b = Math.max(min, Math.min(b, d))
  if (b - a < min) {
    if (keep === 'a') b = a + min
    else a = b - min
  }
  return { a, b }
}

/** «m:ss», «h:mm:ss» или просто секунды; точка и запятая тоже разделители: цифровая клавиатура двоеточия не даёт */
export function parseTime(s: string): number | null {
  const parts = s.trim().split(/[:.,]/)
  if (parts.length > 3 || parts.some(p => !/^\d+$/.test(p))) return null
  const nums = parts.map(Number)
  if (nums.slice(1).some(n => n >= 60)) return null
  return nums.reduce((acc, n) => acc * 60 + n, 0)
}

if (import.meta.env.DEV) {
  const eq = (x: { a: number; b: number }, a: number, b: number) => x.a === a && x.b === b
  console.assert(eq(clampLoop(10, 40, 200), 10, 40), 'clampLoop: в пределах')
  console.assert(eq(clampLoop(199, 229, 200), 198, 200), 'clampLoop: у конца трека')
  console.assert(eq(clampLoop(50, 20, 200), 50, 52), 'clampLoop: B левее A, держим A')
  console.assert(eq(clampLoop(50, 20, 200, 'b'), 18, 20), 'clampLoop: A правее B, держим B')
  console.assert(eq(clampLoop(-5, 300, 200), 0, 200), 'clampLoop: за краями')
  console.assert(parseTime('1:30') === 90 && parseTime('90') === 90 && parseTime('1.05') === 65, 'parseTime: m:ss')
  console.assert(parseTime('1:02:03') === 3723 && parseTime(' 0,07 ') === 7, 'parseTime: h:mm:ss')
  console.assert([':30', '1:75', 'abc', '', '1:2:3:4', '-1'].every(s => parseTime(s) == null), 'parseTime: мусор')
}

function enforceLoop() {
  const l = state.abLoop
  if (l && !audio.paused && audio.currentTime >= l.b) seek(l.a)
}

/** Отрезок a..b (без b: AB_LENGTH секунд от a) в пределах трека, null снимает его. timeupdate реже 4 раз в секунду
 *  и конец отрезка перелетал бы слышно, поэтому пока отрезок задан, его гоняет ещё и 50-мс тик, как на десктопе */
export function setAbLoop(a: number | null, b?: number) {
  clearInterval(abTimer)
  const d = Number.isFinite(audio.duration) ? audio.duration : current()?.duration ?? 0
  if (a == null || !d) return set({ abLoop: null })
  const fresh = !state.abLoop
  const loop = clampLoop(a, b ?? a + AB_LENGTH, d)
  set({ abLoop: loop })
  // новый отрезок ставят, чтобы переслушать момент: сразу туда. Правка краёв перематывает, только если позиция вне отрезка
  if (fresh || audio.currentTime < loop.a || audio.currentTime >= loop.b) seek(loop.a)
  abTimer = setInterval(() => state.abLoop ? enforceLoop() : clearInterval(abTimer), 50)
}

/** Перемешивает один раз то, что ещё не сыграно: вперёд и назад потом идут по одному и тому же порядку */
export function setShuffle(shuffle: boolean) {
  if (shuffle === state.shuffle) return
  const { queue, index } = state
  if (shuffle) {
    unshuffled = queue
    set({ shuffle, queue: [...queue.slice(0, index + 1), ...shuffled(queue.slice(index + 1))] })
  } else if (unshuffled) {
    // добавленное во время shuffle (радио, «Add to queue») остаётся в хвосте
    const restored = [...unshuffled, ...queue.filter(t => !unshuffled!.includes(t))]
    unshuffled = null
    set({ shuffle, queue: restored, index: Math.max(0, restored.indexOf(queue[index])) })
  } else {
    set({ shuffle })
  }
}
export const cycleRepeat = () => set({ repeat: ({ off: 'all', all: 'one', one: 'off' } as const)[state.repeat] })

/** Дизлайк: YouTube учтет в рекомендациях, трек сразу пропускаем */
export function dislikeCurrent() {
  const t = current()
  // у Яндекса дизлайка нет (вне объема)
  if (!t || isYandexId(t.videoId)) return
  // Сразу фиксируем снятие лайка как явную пользовательскую мутацию, чтобы VLLM/кэш не вернули его обратно
  setLikedLocal(t.videoId, false, true)
  emitLikeMutation(t.videoId, false)
  dislike(t.videoId).catch(() => {})
  next()
}

export async function toggleLike() {
  const t = current()
  if (!t || state.liked == null) return
  const liked = !state.liked
  set({ liked })
  try {
    await setLike(t.videoId, liked)
  } catch {
    // setLike сам откатывает последнюю мутацию через emitLikeMutation, если не было более нового клика
  }
}

// --- события аудио

// время прослушивания для статистики; пока затухает прежний трек, в элементе ещё чужой звук (loadedId пуст)
function tickListen() {
  const t = current()
  if (t && !audio.paused && loadedId === t.videoId) listenTick(t, listenRun, audio.currentTime)
}

on('play', () => { set({ playing: true }); MediaSession.setPlaybackState({ playbackState: 'playing' }); syncPosition(); honorSleep(); watchHang() })
on('timeupdate', () => { tickWatchtime(audio.currentTime); markProgress(); enforceLoop(); tickListen(); prepareNext(true) })
/** Состояние паузы. Зовётся и без события (pause(), resume), поэтому повтор безвреден: flushWatchtime на той же позиции молчит */
function onPaused() {
  pauseListen()
  flushWatchtime(audio.currentTime, audio.ended ? 'ended' : 'paused')
  set({ playing: false })
  MediaSession.setPlaybackState({ playbackState: 'paused' })
  syncPosition()
  clearHang()
}
on('pause', onPaused)
on('seeked', syncPosition)
// timeupdate реже 4 раз в секунду, для плавного затухания нужен свой тик; в фоне его душат, тогда хватает timeupdate
let volumeTicker: ReturnType<typeof setInterval> | undefined
function syncTicker() {
  clearInterval(volumeTicker)
  if (!audio.paused && settings.get().crossfade) volumeTicker = setInterval(applyVolume, 50)
  // нормализация могла быть выключена в настройках: коэффициент лежит в переменной и сам не пересчитается
  applyNormalization()
}
on('play', syncTicker)
on('pause', syncTicker)
settings.subscribe(syncTicker)
for (const e of ['timeupdate', 'seeked', 'loadedmetadata']) on(e, applyVolume)
on('loadedmetadata', syncPosition)
on('ended', () => {
  clearHang()
  // прежний трек доиграл, пока затухал перед ручным переключением
  if (state.loading) return
  yaFinish('trackFinished')
  // «конец трека»: пользователь попросил паузу здесь, поэтому ни радио, ни repeat его не продолжают.
  // Флаг живёт до конца трека: смена трека вручную его не снимает, иначе пауза ушла бы не туда
  if (state.stopAtTrackEnd) { set({ stopAtTrackEnd: false }); notify(tr('Sleep timer: end of track')); return }
  // отрезок до самого конца трека: ended приходит раньше, чем его заметит тик
  if (state.abLoop) { audio.currentTime = state.abLoop.a; audio.play(); yaStart(current()!); return }
  if (state.repeat === 'one') { audio.currentTime = 0; audio.play(); yaStart(current()!) } else next()
})

// --- восстановление после протухшей ссылки

// Порог зависания: currentTime не двигается 9 с при playing. Короче — обычная просадка мобильной сети,
// которую элемент отыгрывает сам, а цена ложного срабатывания (минус PO-токен, тишина на пару секунд) выше
// пользы. 403 по протухшей ссылке, наоборот, не отыгрывается никогда: элемент молчит, ошибку не бросает.
const HANG_MS = 9000
let hangTimer: ReturnType<typeof setInterval> | undefined
let hangIndex = -1
let lastPos = -1
let movedAt = 0

function markProgress() {
  if (!hangTimer) return
  lastPos = audio.currentTime
  movedAt = Date.now()
}

function clearHang() {
  clearInterval(hangTimer)
  hangTimer = undefined
}

function watchHang() {
  clearHang()
  if (!current() || audio.paused) return
  hangIndex = state.index
  lastPos = audio.currentTime
  movedAt = Date.now()
  hangTimer = setInterval(() => {
    // пользователь успел переключить трек: восстановление ему уже не нужно
    if (audio.paused || hangIndex !== state.index) return clearHang()
    if (audio.currentTime !== lastPos) { markProgress(); return }
    if (Date.now() - movedAt >= HANG_MS) recover()
  }, 1000)
}

// Одна попытка на сбой: повторный сбой того же трека раньше этого срока перерезолвом не лечится
// (битый поток, мёртвая сеть), и трек пропускается. Позже — это уже новая протухшая ссылка после долгой паузы.
const RECOVER_AGAIN_MS = 60_000
let recoveredFor = ''
let recoveredAt = 0

// stalled отдельно не слушаем: детектор выше идёт всё время, пока playing, и долгий stalled ловит сам
function recover() {
  clearHang()
  const t = current()
  // событие от прежнего источника: пользователь уже переключил трек, и лечить тут нечего
  if (!t || loadedId !== t.videoId) return
  const repeated = recoveredFor === t.videoId && Date.now() - recoveredAt < RECOVER_AGAIN_MS
  // локальный файл не протухает: перерезолв даст тот же файл
  if (repeated || localStream(t.videoId)) return skipBroken(state.index, audio.error?.message || tr('Playback error'))
  recoveredFor = t.videoId
  recoveredAt = Date.now()
  // загрузка могла повиснуть и до первого звука (play() ждёт данных вечно): новый load её перебивает токеном
  load(state.index, true, audio.currentTime, true)
}

// протухшая ссылка (403, в том числе обрыв googlevideo после ~1 МБ без PO-токена) или фатальная ошибка hls.js.
// Пока грузим, отказ источника ловит сам load(): его play() отклоняется
on('error', () => { if (audio.src && !state.loading) recover() })

// --- sleep-таймер

function sleepMinutes(): number | null {
  if (state.sleepAt == null) return null
  return Math.max(0, Math.ceil((state.sleepAt - Date.now()) / 60_000))
}

function clearSleepTicker() {
  clearInterval(sleepTicker)
  sleepTicker = undefined
}

function fireSleepTimer() {
  clearSleepTicker()
  set({ sleepAt: null })
  pause()
  notify(tr('Sleep timer: playback stopped'))
}

// в фоне интервалы душат, поэтому дедлайн проверяется ещё и на старте воспроизведения
function honorSleep() {
  if (state.sleepAt != null && state.sleepAt <= Date.now()) fireSleepTimer()
}

let sleepTicker: ReturnType<typeof setInterval> | undefined
function syncSleepTicker() {
  clearSleepTicker()
  if (state.sleepAt == null) return
  let shown = sleepMinutes()
  // секундный тик, а пересчёт остатка для UI только на смене целой минуты
  sleepTicker = setInterval(() => {
    const left = sleepMinutes()
    if (left == null || !left) return fireSleepTimer()
    if (left === shown) return
    shown = left
    set({})
  }, 1000)
}

/**
 * Минут до остановки звука, null чтобы снять таймер. Дедлайн абсолютный: смена трека его не двигает
 * (таймер сна выключает звук через N минут, а не на N-м треке), поэтому next/prev/jump/removeAt
 * его не трогают. Постановка таймера снимает «конец трека», оба режима сразу не живут.
 */
export function setSleepAt(minutes: number | null): void {
  const on = minutes != null && minutes > 0
  // два «сна» одновременно бессмысленны: минутный снимает «конец трека», а не ждёт своей очереди
  set({ sleepAt: on ? Date.now() + minutes * 60_000 : null, stopAtTrackEnd: on ? false : state.stopAtTrackEnd })
  syncSleepTicker()
}

/** Остаток целыми минутами вверх, null если таймер выключен */
export function useSleepTimer(): number | null {
  return useSyncExternalStore(subscribe, sleepMinutes)
}

/**
 * Остановиться в конце трека, а не через N минут: перемотка и смена трека такую паузу не сдвигают,
 * снимает её только ended. Таймер на минуты при этом выключается молча, звук он не трогает:
 * два «сна» одновременно бессмысленны, а пользователь передумал, а не остановил музыку.
 */
export function setStopAtTrackEnd(stop: boolean): void {
  if (stop && state.sleepAt != null) { clearSleepTicker(); set({ sleepAt: null }) }
  set({ stopAtTrackEnd: stop })
}

// --- шторка и экран блокировки

function updateSession(t: Track) {
  MediaSession.setMetadata({
    title: t.title,
    artist: t.artist,
    album: t.album ?? '',
    artwork: t.thumbnail ? [{ src: t.thumbnail, sizes: '544x544', type: 'image/jpeg' }] : [],
  }).catch(() => {})
}

function syncPosition() {
  // пока трек грузится или элемент ещё чужой, позиция и длительность в нём от прежнего трека
  if (loadedId !== current()?.videoId || !Number.isFinite(audio.duration)) return
  MediaSession.setPositionState({ duration: audio.duration, position: Math.min(audio.currentTime, audio.duration), playbackRate: 1 }).catch(() => {})
}

// setLiked/setRepeat и действия like/repeat добавлены патчем плагина (patches/@capgo+capacitor-media-session).
// Плагин пересобирает состояние шторки с позицией из последнего setPositionState (а он шлётся только на play/pause/seek):
// без свежей позиции прогресс в шторке откатывался назад после лайка или повтора
function setNotificationLike(liked: boolean | null) {
  syncPosition()
  // null у плагина убирает кнопку, и на каждой смене трека шторка прыгала: кнопка пропадала до прихода статуса.
  // Пока статус в пути, держим пустое сердце. Гостю и без сети он не придёт, там кнопка скрыта, а не мертва
  ;(MediaSession as any).setLiked({ liked: liked ?? (likeSeen && navigator.onLine ? false : null) }).catch(() => {})
}
function setNotificationRepeat(repeat: Repeat) {
  syncPosition()
  ;(MediaSession as any).setRepeat({ repeat }).catch(() => {})
}
setNotificationRepeat(state.repeat)
MediaSession.setActionHandler({ action: 'like' as any }, () => toggleLike())
MediaSession.setActionHandler({ action: 'repeat' as any }, () => cycleRepeat())
MediaSession.setActionHandler({ action: 'play' }, () => play())
MediaSession.setActionHandler({ action: 'pause' }, () => pause())
MediaSession.setActionHandler({ action: 'nexttrack' }, () => next())
MediaSession.setActionHandler({ action: 'previoustrack' }, () => prev())
MediaSession.setActionHandler({ action: 'seekto' }, d => d.seekTime != null && seek(d.seekTime))
// страховка: событие play/pause могло потеряться, пока страница спала в фоне. Не visibilitychange (см. App.tsx).
// Во время load() расхождение законное: прежний трек затухает при playing: false
CapApp.addListener('resume', () => {
  if (state.loading || state.playing !== audio.paused) return
  if (audio.paused) return onPaused()
  set({ playing: true })
  MediaSession.setPlaybackState({ playbackState: 'playing' })
})
// --- качество потока

/**
 * Смена качества (настройка или сеть под auto) на ходу: YouTube-трек из сети перезагружается с той же позиции.
 * Скачанный файл и SoundCloud от качества не зависят. Во время загрузки не трогаем: load() сверится сам в конце
 */
function qualityStale() {
  const t = current()
  return !!t && !state.loading && loadedId === t.videoId && loadedQuality !== streamQuality() && audio.src.includes('.googlevideo.com/')
}
function syncQuality() {
  if (!qualityStale()) return
  // ссылка нового качества резолвится, пока играет старая: load() возьмёт её из кэша resolve, и тишина сводится
  // к буферизации. Не резолвится (сеть): доигрываем старую
  const token = loadToken
  resolve(current()!).then(() => {
    if (token === loadToken && qualityStale()) load(state.index, !audio.paused, audio.currentTime)
  }, () => {})
}
settings.subscribe(syncQuality)

// effectiveType считается по скользящим замерам RTT и скорости и на мобильной сети то и дело пересекает границу 3g/4g;
// перезагрузка на каждом пересечении рвала бы трек паузами. Сеть меняет качество, только продержавшись NET_SETTLE_MS
const NET_SETTLE_MS = 20_000
let netTimer: ReturnType<typeof setTimeout> | undefined
connection?.addEventListener('change', () => {
  clearTimeout(netTimer)
  netTimer = setTimeout(() => { netTimer = undefined; syncQuality() }, NET_SETTLE_MS)
})

// первый трек после запуска не ждёт создания BotGuard; отложено, чтобы не мешать первой отрисовке.
// Поток восстановленного трека и соединение с ним тоже заранее: первый тап «play» стартует сразу
setTimeout(() => {
  warmPoToken()
  if (navigator.onLine) {
    loadLiked().then(() => {
      const cur = current()
      if (cur && state.liked == null && isTrackLiked(cur)) set({ liked: true })
    }, () => {})
  }
  const t = current()
  if (t && navigator.onLine) resolve(t).then(warmConnection, () => {})
}, 3000)
