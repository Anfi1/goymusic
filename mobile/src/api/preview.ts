import { useSyncExternalStore } from 'react'
import { gainFor } from './loudness'
import { measureSource, streamOf } from './overrides'
import { audio, pickElement, progressSubscription, play, releaseSource, sourceInto } from './player'
import { createPair, setLevel } from './audio-graph'
import { settings } from './settings'
import type { Track } from '../types'

// Предпрослушивание варианта замены: свой элемент, очередь, индекс и учёт YouTube не трогаем, в историю
// ничего не пишем. Основной трек на время превью встаёт на паузу (два звука разом не дают понять, тот ли
// это трек) и продолжает, когда превью закончилось.

// своя пара, как у плеера: вариант с SoundCloud усиливается тем же графом, YouTube-вариант только приглушается
const pair = createPair()
let el = pair[0]
const subscribeProgress = progressSubscription(pair)

let playing: string | null = null
/** растущий счётчик: пока грузили поток, превью могли закрыть или открыть другое */
let token = 0
/** основной плеер играл до превью */
let resumeMain = false

const listeners = new Set<() => void>()
const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } }
const emit = () => listeners.forEach(l => l())

// Отрывок может кончиться, а поток отвалиться: превью снимается и в том, и в другом случае
for (const e of pair) {
  e.addEventListener('ended', () => { if (playing && e === el) stopPreview() })
  e.addEventListener('error', () => { if (playing && e === el) stopPreview() })
}

/** Громкость ровно та, с какой вариант зазвучит после выбора: то же правило и тот же потолок, что у плеера */
const levelFor = (loudnessDb: number | null) => setLevel(el, gainFor(settings.get().normalize ? loudnessDb : null))

/** Превью идёт: videoId активного варианта или null */
export function usePreviewing(): string | null {
  return useSyncExternalStore(subscribe, () => playing)
}

export function isPreviewing(track: Track): boolean {
  return playing === track.videoId
}

/** Позиция превью для полосы перемотки */
export function usePreviewProgress(): { time: number; duration: number } {
  const time = useSyncExternalStore(
    subscribeProgress,
    () => Math.floor(el.currentTime * 4) / 4,
  )
  return { time, duration: Number.isFinite(el.duration) ? el.duration : 0 }
}

export function seekPreview(t: number): void {
  el.currentTime = t
}

/** Промис не отклоняется: об ошибке узнают по isPreviewing() после await. track — вариант замены, не оригинал */
export async function startPreview(track: Track): Promise<void> {
  halt()
  const mine = ++token
  if (!audio.paused) { resumeMain = true; audio.pause() }
  try {
    const s = await streamOf(track.videoId)
    if (mine !== token) return
    el = pickElement(pair, s.url)
    await sourceInto(el, s.url)
    if (mine !== token) return
    levelFor(s.loudnessDb)
    await el.play()
    if (mine !== token) return
    // состояние загорается только когда звук действительно пошёл
    playing = track.videoId
    emit()
    // SoundCloud без замера стартует с ориентиром, замер приходит через пару секунд и подправляет громкость
    measureSource(track).then(db => { if (mine === token && db != null) levelFor(db) })
  } catch {
    if (mine === token) stopPreview()
  }
}

/** Снять превью, не трогая основной плеер: следующее превью или выбор варианта решают за него сами */
function halt() {
  token++
  const was = playing
  playing = null
  el.pause()
  releaseSource(el)
  if (was) emit()
}

/** resume: вернуть основной трек, если он играл до превью. Выбор варианта перезапускает его сам */
export function stopPreview(resume = true): void {
  halt()
  if (resume && resumeMain && audio.src) play()
  resumeMain = false
}
