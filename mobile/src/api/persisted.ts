import { useSyncExternalStore } from 'react'

/** Запись в localStorage с подпиской для React: set заменяет объект целиком, чтобы снимок менялся по ссылке */
export function persisted<T extends object>(key: string, initial: T) {
  // поверх initial: новые поля появляются со значениями по умолчанию и у старой записи
  let value: T = (() => { try { return { ...initial, ...JSON.parse(localStorage.getItem(key) || 'null') } } catch { return initial } })()
  const listeners = new Set<() => void>()
  const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } }
  return {
    get: () => value,
    set(next: T) {
      value = next
      try { localStorage.setItem(key, JSON.stringify(next)) } catch { /* квота */ }
      listeners.forEach(l => l())
    },
    subscribe,
    use: <R,>(select: (v: T) => R): R => useSyncExternalStore(subscribe, () => select(value)),
  }
}
