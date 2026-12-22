/**
 * Вспомогательные функции устойчивого получения потока YouTube на мобилке:
 * отделяют /player (обязательный) от /next (опциональный статус лайка)
 * и восстанавливают воспроизведение при HTTP 403 (протухшие/ротированные куки, stale visitorData).
 */

export function isHttp403Error(err: unknown): boolean {
  if (!err) return false
  const anyErr = err as { status?: unknown; info?: { status?: unknown }; message?: unknown }
  if (anyErr.status === 403 || anyErr.info?.status === 403) return true
  const msg = typeof anyErr.message === 'string' ? anyErr.message : String(err)
  return /\bstatus code 403\b|\bHTTP\s*403\b|\b403\b.*Forbidden/i.test(msg)
}

/**
 * Достает статус лайка из ответа /next (формат youtubei.js parse: true или raw JSON).
 * Возвращает null, если /next не пришел (например 403) или кнопки лайка нет.
 */
export function extractLikeStatusFromNext(nextPage: unknown): boolean | null {
  if (!nextPage || typeof nextPage !== 'object') return null
  const page = nextPage as Record<string, any>
  const overlay = typeof page.player_overlays?.item === 'function'
    ? page.player_overlays.item()
    : page.player_overlays
  const actions: unknown = overlay?.actions
  if (Array.isArray(actions)) {
    const like = actions.find((a: any) => a?.type === 'LikeButton')?.like_status
    if (typeof like === 'string') return like === 'LIKE'
  }
  const rawActions: unknown = page.playerOverlays?.playerOverlayRenderer?.actions
  if (Array.isArray(rawActions)) {
    for (const a of rawActions) {
      const status = (a as any)?.likeButtonRenderer?.likeStatus
      if (typeof status === 'string') return status === 'LIKE'
    }
  }
  return null
}

export interface ResolvePlayerDeps<TClient, TInfo> {
  hasAuthCookie: () => boolean
  getClient: () => Promise<TClient>
  refreshClient: () => Promise<TClient | null>
  getGuestClient: () => Promise<TClient>
  fetchBasicInfo: (client: TClient, videoId: string, poToken?: string) => Promise<TInfo>
}

export interface ResolvedPlayerInfo<TClient, TInfo> {
  info: TInfo
  client: TClient
  usedGuest: boolean
}

/**
 * Получает /player через getBasicInfo (без /next).
 * При 403: сначала пробует перечитать свежие куки из WebView и пересоздать клиент,
 * если снова 403 (или пользователь уже гость) - откатывается на чистый гостевой клиент без кэша сессии.
 */
export async function resolveBasicPlayerInfo<TClient, TInfo>(
  deps: ResolvePlayerDeps<TClient, TInfo>,
  videoId: string,
  poToken?: string,
): Promise<ResolvedPlayerInfo<TClient, TInfo>> {
  const primary = await deps.getClient()
  try {
    const info = await deps.fetchBasicInfo(primary, videoId, poToken)
    return { info, client: primary, usedGuest: false }
  } catch (err) {
    if (!isHttp403Error(err)) throw err
  }

  if (deps.hasAuthCookie()) {
    const refreshed = await deps.refreshClient().catch(() => null)
    if (refreshed) {
      try {
        const info = await deps.fetchBasicInfo(refreshed, videoId, poToken)
        return { info, client: refreshed, usedGuest: false }
      } catch (err) {
        if (!isHttp403Error(err)) throw err
      }
    }
  }

  const guest = await deps.getGuestClient()
  const info = await deps.fetchBasicInfo(guest, videoId, poToken)
  return { info, client: guest, usedGuest: true }
}
