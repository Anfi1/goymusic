/**
 * Синхронизация статуса лайка между кэшем потоков (streams), очередью и постраничной загрузкой VLLM.
 * Чистые хелперы вынесены отдельно для юнит-тестов без Capacitor/DOM.
 */

export interface StreamLikeEntry {
  liked: boolean | null
}

/**
 * Слияние страницы плейлиста лайков (VLLM) с текущим множеством и локальными мутациями.
 * Если пагинация завершилась полностью (complete = true), устаревшие id из localStorage удаляются,
 * но локально поставленные лайки (mutations.get(id) === true) сохраняются, а снятые (false) не возвращаются.
 */
export function mergeLikedPage(
  current: ReadonlySet<string>,
  pageIds: Iterable<string>,
  mutations: ReadonlyMap<string, boolean>,
  complete: boolean,
  allFetched?: ReadonlySet<string>,
): Set<string> {
  const next = complete && allFetched ? new Set(allFetched) : new Set(current)
  for (const id of pageIds) {
    if (id) next.add(id)
  }
  for (const [id, liked] of mutations) {
    if (liked) next.add(id)
    else next.delete(id)
  }
  return next
}

/**
 * Трекер локальных мутаций лайка для защиты кэша StreamInfo и in-flight запросов streamOf/getTracking.
 * Решает две гонки:
 * 1. Кэшированный StreamInfo со старым liked: false не стирает лайк при переключении трека туда-обратно.
 * 2. Запрос потока, запущенный до клика по лайку, не откатывает свежий локальный статус при завершении.
 */
export function createStreamLikeTracker() {
  const versions = new Map<string, number>()
  const mutated = new Map<string, boolean>()

  const versionOf = (videoId: string): number => versions.get(videoId) ?? 0

  const recordMutation = (videoId: string, liked: boolean): number => {
    const next = versionOf(videoId) + 1
    versions.set(videoId, next)
    mutated.set(videoId, liked)
    return next
  }

  /**
   * Сверка свежеполученного ответа потока/трекинга с версией на момент старта запроса.
   * Если за время запроса пользователь успел изменить лайк, возвращаем локальное значение.
   */
  const resolveIncomingLike = (
    videoId: string,
    startedVersion: number,
    incomingLiked: boolean | null,
  ): { liked: boolean | null; stale: boolean } => {
    if (versionOf(videoId) !== startedVersion && mutated.has(videoId)) {
      return { liked: mutated.get(videoId)!, stale: true }
    }
    return { liked: incomingLiked, stale: false }
  }

  /**
   * Патчит закэшированный StreamInfo новым статусом лайка, чтобы повторное чтение кэша
   * (при переключении трека туда-обратно) не возвращало устаревший снимок.
   */
  const patchResolvedStream = <T extends StreamLikeEntry>(stream: T, liked: boolean): T => {
    stream.liked = liked
    return stream
  }

  const reset = () => {
    versions.clear()
    mutated.clear()
  }

  return {
    versionOf,
    recordMutation,
    resolveIncomingLike,
    patchResolvedStream,
    reset,
  }
}

export function loadStoredLikedIds(storage: Pick<Storage, 'getItem'> | null | undefined, key: string): Set<string> {
  if (!storage) return new Set()
  try {
    const raw = storage.getItem(key)
    if (!raw) return new Set()
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return new Set()
    return new Set(parsed.filter((x): x is string => typeof x === 'string' && x.length > 0))
  } catch {
    return new Set()
  }
}

export function saveStoredLikedIds(
  storage: Pick<Storage, 'setItem' | 'removeItem'> | null | undefined,
  key: string,
  ids: ReadonlySet<string>,
): void {
  if (!storage) return
  try {
    if (ids.size === 0) storage.removeItem(key)
    else storage.setItem(key, JSON.stringify([...ids]))
  } catch {
    // квота localStorage
  }
}
