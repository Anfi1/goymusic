import { useSyncExternalStore } from 'react'

// Множество лайкнутых треков Яндекса ('ym:<id>'), без сети: его читает и поток (yandex.ts), и строки списков.
// Живёт до конца сессии и правится на месте, как у YouTube (music.ts)
let ids = new Set<string>()
// тронутые руками, пока шла загрузка: их состояние новее ответа сервера
const touched = new Set<string>()
const listeners = new Set<() => void>()

// снимок меняется ссылкой: useSyncExternalStore перерисовывает подписчиков только по новому объекту
const publish = (next: Set<string>) => { ids = next; listeners.forEach(l => l()) }
export const subscribeLiked = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } }

export const useLikedIds = (): ReadonlySet<string> => useSyncExternalStore(subscribeLiked, () => ids)
export const isLiked = (videoId: string): boolean => ids.has(videoId)

/** Ответ сервера заменяет множество, кроме треков, которые пользователь успел тронуть за время запроса */
export function mergeLiked(videoIds: string[]): void {
  const next = new Set(videoIds)
  for (const id of touched) ids.has(id) ? next.add(id) : next.delete(id)
  touched.clear()
  publish(next)
}

/** Смена аккаунта: чужие лайки не должны остаться */
export const resetLiked = () => { touched.clear(); publish(new Set()) }

export function setLikedLocal(videoId: string, liked: boolean): void {
  touched.add(videoId)
  if (ids.has(videoId) === liked) return
  const next = new Set(ids)
  liked ? next.add(videoId) : next.delete(videoId)
  publish(next)
}
