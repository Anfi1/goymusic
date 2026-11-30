import { useSyncExternalStore } from 'react'
import { Capacitor } from '@capacitor/core'
import { Directory, Filesystem } from '@capacitor/filesystem'
import type { StreamInfo } from './yt'
import { FILE_PREFIX, fileStream, getOverride, isFileOverride, measureSource, overrideStream, rememberUri, streamOf, useOverride } from './overrides'
import { persisted } from './persisted'
import { isYandexId } from './yandexTrack'
import { t } from '../i18n'
import type { Page, Track } from '../types'

export type DownloadState = 'none' | 'downloading' | 'done'

export interface Download {
  track: Track
  /** file:// в данных приложения */
  uri: string
  size: number
  loudnessDb: number | null
  savedAt: number
}

const store = persisted<Record<string, Download>>('gm-downloads', {})
const active = new Set<string>()
// ponytail: с заменой на SoundCloud внутри mp3, но WebView определяет формат по содержимому, расширение не мешает
// Яндекс: mp3, без двоеточия в имени файла; запись в store по-прежнему под videoId
const fileOf = (videoId: string) => (isYandexId(videoId) ? `music/${videoId.replace(':', '-')}.mp3` : `music/${videoId}.webm`)
// перерисовать подписчиков, не меняя сами данные
const touch = () => store.set({ ...store.get() })

const CHUNK = 10_000_000
const inData = { directory: Directory.Data }
// recursive у downloadFile на Android не создаёт папки
const musicDir = () => Filesystem.mkdir({ path: 'music', ...inData, recursive: true }).catch(() => {})

// googlevideo отдаёт диапазон до ~10 МБ на полной скорости, а цельный файл режет до скорости
// воспроизведения (4 МБ качались 100 с против 2 с), поэтому качаем кусками и склеиваем
async function fetchTo(url: string, size: number, path: string) {
  await musicDir()
  if (!size) return Filesystem.downloadFile({ url, path, ...inData })
  const part = `${path}.part`
  try {
    for (let from = 0; from < size; from += CHUNK) {
      const range = `&range=${from}-${Math.min(from + CHUNK, size) - 1}`
      await Filesystem.downloadFile({ url: url + range, path: from ? part : path, ...inData })
      if (from) await Filesystem.appendFile({ path, data: (await Filesystem.readFile({ path: part, ...inData })).data as string, ...inData })
    }
  } finally {
    await Filesystem.deleteFile({ path: part, ...inData }).catch(() => {})
  }
}

const base64 = (blob: Blob) => new Promise<string>((done, fail) => {
  const r = new FileReader()
  r.onload = () => done((r.result as string).split(',')[1])
  r.onerror = () => fail(r.error)
  r.readAsDataURL(blob)
})

/** Копия файла в папку загрузок, возвращает путь относительно Directory.Data и полный file://.
 * Кусками: большой файл целиком в base64-строку не влезет */
export async function saveFile(file: Blob, name: string): Promise<{ path: string; uri: string }> {
  await musicDir()
  const path = `music/${name}`
  const COPY = 4_000_000
  await Filesystem.writeFile({ path, data: await base64(file.slice(0, COPY)), ...inData })
  for (let from = COPY; from < file.size; from += COPY) {
    await Filesystem.appendFile({ path, data: await base64(file.slice(from, from + COPY)), ...inData })
  }
  const uri = (await Filesystem.stat({ path, ...inData })).uri
  // замена помнит относительный путь, а играть можно только по абсолютному: подкладываем URI сразу
  rememberUri(path, uri)
  return { path, uri }
}

/** Скачать аудио трека на устройство (с учётом замены источника) */
export async function downloadTrack(track: Track): Promise<void> {
  const id = track.videoId
  if (store.get()[id] || active.has(id) || isFileOverride(id)) return
  active.add(id)
  touch()
  try {
    // с заменой качается её источник: другое YouTube-видео или mp3 SoundCloud (файл-замена уже на телефоне)
    const alt = getOverride(id)
    // Яндекс: ссылка живёт около минуты, поэтому она резолвится здесь и качается сразу; качество всегда высокое (streamOf по умолчанию)
    const s = await streamOf(alt?.videoId ?? id, 'high')
    if (s.url.includes('.m3u8')) throw new Error(t('this SoundCloud source is stream-only'))
    const path = fileOf(id)
    // clen в ссылке googlevideo: полный размер потока
    const expected = Number(new URL(s.url).searchParams.get('clen'))
    // оборванная загрузка не должна оставить кусок файла на диске
    await fetchTo(s.url, expected, path).catch(async e => { await Filesystem.deleteFile({ path, ...inData }).catch(() => {}); throw e })
    const { size, uri } = await Filesystem.stat({ path, ...inData })
    if (expected && size < expected) {
      await Filesystem.deleteFile({ path, ...inData }).catch(() => {})
      throw new Error(t('incomplete file ({size} of {expected} bytes)', { size, expected }))
    }
    // SoundCloud-замена, не измеренная при выборе (из прежних версий), без замера осталась бы с ориентиром навсегда
    const loudnessDb = (alt && await measureSource(alt)) ?? s.loudnessDb
    store.set({ ...store.get(), [id]: { track, uri, size, loudnessDb, savedAt: Date.now() } })
  } finally {
    active.delete(id)
    touch()
  }
}

/** true, если скачанная копия была. Запись уходит до удаления файла: плеер не должен успеть её увидеть */
export async function removeDownload(videoId: string): Promise<boolean> {
  if (!store.get()[videoId]) return false
  const { [videoId]: _, ...rest } = store.get()
  store.set(rest)
  await Filesystem.deleteFile({ path: fileOf(videoId), ...inData }).catch(() => {})
  return true
}

/** Скачанный трек или замена файлом как поток: играет без сети */
export function localStream(videoId: string): StreamInfo | null {
  // у файловой замены своя измеренная громкость, у скачанного трека та, что пришла с потоком
  const override = overrideStream(videoId)
  if (override) return override
  const d = store.get()[videoId]
  return d ? fileStream(Capacitor.convertFileSrc(d.uri), d.loudnessDb) : null
}

/** Состояние скачивания трека, перерисовывается при изменениях */
export function useDownloadState(videoId: string): DownloadState {
  // замена файлом уже лежит на телефоне
  const file = useOverride(videoId)?.videoId.startsWith(FILE_PREFIX)
  return store.use(all => (active.has(videoId) ? 'downloading' : all[videoId] || file ? 'done' : 'none'))
}

/** Скачанные треки, новые сверху */
export function useDownloads(): Download[] {
  const all = store.use(v => v)
  return Object.values(all).sort((a, b) => b.savedAt - a.savedAt)
}

// --- скачивание альбома/плейлиста целиком

export interface Batch {
  title: string
  done: number
  total: number
  failed: number
  /** плашка свёрнута, скачивание идёт */
  collapsed: boolean
  /** всё кончилось (или отменено), плашка ждёт закрытия */
  finished: boolean
}

let batch: Batch | null = null
let cancelled = false
const batchListeners = new Set<() => void>()
const setBatch = (next: Batch | null) => { batch = next; batchListeners.forEach(l => l()) }
const patchBatch = (p: Partial<Batch>) => batch && setBatch({ ...batch, ...p })

export const useBatch = (): Batch | null =>
  useSyncExternalStore(l => { batchListeners.add(l); return () => { batchListeners.delete(l) } }, () => batch)

export const cancelBatch = () => { cancelled = true }
export const collapseBatch = (collapsed: boolean) => patchBatch({ collapsed })
export const dismissBatch = () => { if (batch?.finished) setBatch(null) }

/** Качает треки по одному (googlevideo и так отдаёт каждый на полной скорости); уже скачанные downloadTrack пропускает.
 *  Отмена срабатывает после текущего трека */
export async function downloadBatch(title: string, first: Page<Track>): Promise<void> {
  if (batch && !batch.finished) return
  cancelled = false
  setBatch({ title, done: 0, total: first.items.length, failed: 0, collapsed: false, finished: false })
  const queue = [...first.items]
  let page = first
  let done = 0
  let failed = 0
  for (let i = 0; !cancelled; i++) {
    // страницы плейлиста подгружаем по мере надобности: total растёт
    while (i >= queue.length && page.next && !cancelled) {
      try { page = await page.next() } catch { break }
      queue.push(...page.items)
      patchBatch({ total: queue.length })
    }
    if (i >= queue.length) break
    await downloadTrack(queue[i]).catch(() => { failed++ })
    patchBatch({ done: ++done, failed })
  }
  patchBatch({ finished: true, collapsed: false })
  // итог «всё скачано» висит 5 секунд и уходит сам; со сбоями остаётся, пока не закроют, чтобы их заметили.
  // Начатое за это время новое скачивание dismissBatch не тронет: он закрывает только законченное
  if (!failed && !cancelled) setTimeout(dismissBatch, 5000)
}
