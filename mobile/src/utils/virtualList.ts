export interface VirtualWindowInput {
  scrollTop: number
  viewportHeight: number
  listOffsetTop: number
  itemCount: number
  rowHeight: number
  overscan?: number
}

export interface VirtualWindow {
  start: number
  end: number
  topOffset: number
  totalHeight: number
}

/**
 * Вычисляет диапазон видимых строк (с запасом overscan) для фиксированной высоты строки.
 * Возвращает полуоткрытый интервал [start, end), смещение topOffset и полную высоту totalHeight.
 */
export function computeVirtualWindow({
  scrollTop,
  viewportHeight,
  listOffsetTop,
  itemCount,
  rowHeight,
  overscan = 8,
}: VirtualWindowInput): VirtualWindow {
  if (itemCount <= 0 || rowHeight <= 0) {
    return { start: 0, end: 0, topOffset: 0, totalHeight: 0 }
  }
  const totalHeight = itemCount * rowHeight
  const safeViewport = Math.max(viewportHeight, rowHeight * 6)
  const relTop = Math.max(0, scrollTop - listOffsetTop)
  const relBottom = Math.max(0, scrollTop + safeViewport - listOffsetTop)
  const rawStart = Math.floor(relTop / rowHeight) - overscan
  const rawEnd = Math.ceil(relBottom / rowHeight) + overscan
  const start = Math.max(0, Math.min(itemCount, rawStart))
  const end = Math.max(start, Math.min(itemCount, rawEnd))
  return {
    start,
    end,
    topOffset: start * rowHeight,
    totalHeight,
  }
}

/**
 * Стабильные React-ключи для треков: не зависят от позиции в отсортированном списке.
 * При дубликатах videoId добавляется номер вхождения (#2, #3...), чтобы ключи оставались уникальными.
 */
export function buildStableTrackKeys(tracks: readonly { videoId: string }[]): string[] {
  const seen = new Map<string, number>()
  return tracks.map(track => {
    const id = track.videoId
    const count = (seen.get(id) ?? 0) + 1
    seen.set(id, count)
    return count === 1 ? id : `${id}#${count}`
  })
}

/**
 * Ограничивает очередь при сохранении в localStorage окном вокруг текущего трека,
 * чтобы очередь из 4000 лайков не тормозила UI и не упиралась в квоту WebView.
 */
export function sliceQueueForStorage<T>(
  queue: readonly T[],
  index: number,
  maxItems = 200,
): { queue: T[]; index: number } {
  if (queue.length <= maxItems) {
    return {
      queue: queue.slice(),
      index: Math.max(0, Math.min(queue.length - 1, index)),
    }
  }
  const safeIndex = Math.max(0, Math.min(queue.length - 1, index))
  const before = Math.floor(maxItems / 3)
  let start = Math.max(0, safeIndex - before)
  if (start + maxItems > queue.length) {
    start = Math.max(0, queue.length - maxItems)
  }
  const end = Math.min(queue.length, start + maxItems)
  return {
    queue: queue.slice(start, end),
    index: safeIndex - start,
  }
}

/** Быстрое сравнение двух Set по содержимому, чтобы не рассылать и не сериализовать неизменившееся множество. */
export function setsEqual(a: ReadonlySet<string>, b: ReadonlySet<string>): boolean {
  if (a === b) return true
  if (a.size !== b.size) return false
  for (const v of a) {
    if (!b.has(v)) return false
  }
  return true
}
