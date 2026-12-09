/**
 * Синхронизация статуса лайка между кэшем потоков (streams), очередью и постраничной загрузкой VLLM.
 * Чистые хелперы вынесены отдельно для юнит-тестов без Capacitor/DOM.
 */

export interface StreamLikeEntry {
  liked: boolean | null
}

export interface LikeableTrack {
  videoId: string
  likeTargetId?: string
  liked?: boolean
}

/**
 * Единое разрешение статуса лайка трека с приоритетом:
 * 1. Явная локальная мутация пользователя (лайк/снятие/дизлайк)
 * 2. Синхронизированное или наблюденное множество лайков (по videoId или likeTargetId)
 * 3. Факт положительного лайка с YouTube на самом объекте трека (track.liked === true),
 *    если VLLM еще не синхронизировался или трек не попал в загруженные страницы
 */
export function resolveTrackLiked(
  track: LikeableTrack,
  likedIds: ReadonlySet<string>,
  localMutations?: ReadonlyMap<string, boolean>,
): boolean {
  const id = track.videoId
  const targetId = track.likeTargetId
  if (localMutations?.has(id)) return localMutations.get(id)!
  if (targetId && localMutations?.has(targetId)) return localMutations.get(targetId)!
  if (likedIds.has(id) || (targetId && likedIds.has(targetId))) return true
  return track.liked === true
}

/**
 * Слияние страницы плейлиста лайков (VLLM) с текущим множеством, наблюденными YT-лайками и локальными мутациями.
 * Если пагинация завершилась полностью (complete = true) и сервер вернул непустой список, устаревшие id из localStorage
 * удаляются, но подтвержденные YouTube в сессии лайки (observed) и локальные мутации (mutations) сохраняются.
 * Пустой allFetched при непустом current не стирает кэш (защита от обрезанного/сбойного ответа VLLM).
 */
export function mergeLikedPage(
  current: ReadonlySet<string>,
  pageIds: Iterable<string>,
  mutations: ReadonlyMap<string, boolean>,
  complete: boolean,
  allFetched?: ReadonlySet<string>,
  observed?: ReadonlySet<string>,
): Set<string> {
  const canReplace = complete && !!allFetched && (allFetched.size > 0 || current.size === 0)
  const next = canReplace ? new Set(allFetched) : new Set(current)
  for (const id of pageIds) {
    if (id) next.add(id)
  }
  if (observed) {
    for (const id of observed) {
      if (id) next.add(id)
    }
  }
  for (const [id, liked] of mutations) {
    if (liked) next.add(id)
    else next.delete(id)
  }
  return next
}

const DEFAULT_MUTATION_STICKY_MS = 60_000

/**
 * Трекер локальных мутаций лайка для защиты кэша StreamInfo и ответов streamOf/getTracking.
 * Решает три гонки:
 * 1. Кэшированный StreamInfo со старым liked: false не стирает лайк при переключении трека туда-обратно.
 * 2. Запрос потока, запущенный до клика по лайку, не откатывает свежий локальный статус при завершении.
 * 3. Повторный запрос /next вскоре после клика (read-after-write задержка YouTube) не перезаписывает локальное решение.
 */
export function createStreamLikeTracker(
  now: () => number = () => Date.now(),
  stickyMs = DEFAULT_MUTATION_STICKY_MS,
) {
  const versions = new Map<string, number>()
  const mutated = new Map<string, { liked: boolean; at: number }>()

  const versionOf = (videoId: string): number => versions.get(videoId) ?? 0

  const recordMutation = (videoId: string, liked: boolean): number => {
    const next = versionOf(videoId) + 1
    versions.set(videoId, next)
    mutated.set(videoId, { liked, at: now() })
    return next
  }

  /**
   * Сверка свежеполученного ответа потока/трекинга с версией на момент старта запроса
   * и окном защиты после недавнего локального клика.
   */
  const resolveIncomingLike = (
    videoId: string,
    startedVersion: number,
    incomingLiked: boolean | null,
  ): { liked: boolean | null; stale: boolean } => {
    const entry = mutated.get(videoId)
    if (entry) {
      if (versionOf(videoId) !== startedVersion) {
        return { liked: entry.liked, stale: true }
      }
      if (incomingLiked === entry.liked) {
        return { liked: incomingLiked, stale: false }
      }
      if (incomingLiked != null && incomingLiked !== entry.liked && (now() - entry.at) < stickyMs) {
        return { liked: entry.liked, stale: true }
      }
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
