export type AuthState = 'loading' | 'in' | 'out' | 'guest'
export type SourceMode = 'youtube' | 'yandex'

export interface AutoModeInput {
  auth: AuthState
  prevAuth: AuthState
  hasYandex: boolean
  prevHasYandex: boolean
  mode: SourceMode
}

/**
 * Автоматический выбор источника приложения при изменении состояния авторизации.
 * Возвращает новый режим, только если переключение необходимо, иначе null (ручной выбор пользователя не трогаем).
 */
export function resolveAutoMode({ auth, prevAuth, hasYandex, prevHasYandex, mode }: AutoModeInput): SourceMode | null {
  if (auth === 'loading') return null
  // Токен Яндекса пропал: оставаться в режиме Яндекса нельзя
  if (!hasYandex) return mode === 'yandex' ? 'youtube' : null
  // Только что вошли в Яндекс без аккаунта YouTube (экран входа, шторка аккаунта, настройки)
  if (!prevHasYandex && hasYandex && auth !== 'in') return mode === 'yandex' ? null : 'yandex'
  // Старт приложения с аккаунтом "только Яндекс" (без входа в Google и без гостевого флага),
  // если режим остался на youtube из-за прежней гонки входа
  if (prevAuth === 'loading' && auth === 'out' && hasYandex && mode !== 'yandex') return 'yandex'
  return null
}

const MIXES_UNAVAILABLE_RE = /\bstatus code (401|403|500)\b|must be signed in/i

/** Ошибки /browse (FEmusic_mixed_for_you), при которых персональные миксы недоступны и нужно перейти на fallback */
export function isMixesUnavailableError(err: unknown): boolean {
  const message = err instanceof Error ? err.message : String(err ?? '')
  return MIXES_UNAVAILABLE_RE.test(message)
}
