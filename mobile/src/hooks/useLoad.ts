import { useCallback, useEffect, useRef, useState } from 'react'
import { useOnline } from './useOnline'
import type { Page } from '../types'
import { t } from '../i18n'

// Кэш страниц на время сессии: назад по стеку открывается мгновенно
const cache = new Map<string, unknown>()

const OFFLINE = "You're offline"

/** Без сети не грузит (ошибка OFFLINE, кэш отдаётся), с возвратом сети догружает сам */
export function useLoad<T>(key: string | null, fn: () => Promise<T>) {
  const online = useOnline()
  const [nonce, setNonce] = useState(0)
  const loadedKey = useRef(key)
  const [state, setState] = useState<{ data?: T; error?: string; loading: boolean }>(
    () => ({ data: key ? cache.get(key) as T : undefined, loading: !!key && !cache.has(key) }),
  )

  useEffect(() => {
    if (!key) return
    if (cache.has(key)) { setState({ data: cache.get(key) as T, loading: false }); return }
    if (!online) { setState({ error: t(OFFLINE), loading: false }); return }
    let alive = true
    // reload() того же ключа (pull-to-refresh) не прячет прежние данные, пока грузятся новые
    const keep = loadedKey.current === key
    loadedKey.current = key
    setState(s => ({ data: keep ? s.data : undefined, loading: true }))
    fn().then(
      data => { cache.set(key, data); if (alive) setState({ data, loading: false }) },
      e => { if (alive) setState(s => ({ data: keep ? s.data : undefined, error: e?.message ?? String(e), loading: false })) },
    )
    return () => { alive = false }
    // fn пересоздаётся на каждый рендер, ключ однозначно её описывает
  }, [key, nonce, online])

  const reload = useCallback(() => { if (key) cache.delete(key); setNonce(n => n + 1) }, [key])
  return { ...state, reload }
}

/** Накопление страниц Page<T> для бесконечной прокрутки (с опциональной автодогрузкой всех страниц) */
export function usePages<T>(first: Page<T> | undefined, opts?: { loadAll?: boolean; maxPages?: number }) {
  const maxPages = opts?.maxPages ?? 50
  const loadAll = !!opts?.loadAll
  const [pages, setPages] = useState<{ items: T[]; next?: Page<T>['next']; busy: boolean; failed: boolean; pageCount: number }>({
    items: [],
    busy: false,
    failed: false,
    pageCount: 0,
  })
  // запрос уходит вне функции-обновлятора: в StrictMode её вызывают дважды
  const current = useRef(pages)
  current.current = pages
  const genRef = useRef(0)

  useEffect(() => {
    genRef.current += 1
    const initial = { items: first?.items ?? [], next: first?.next, busy: false, failed: false, pageCount: first ? 1 : 0 }
    current.current = initial
    setPages(initial)
  }, [first])

  const loadMore = useCallback(() => {
    const p = current.current
    if (!p.next || p.busy) return
    const gen = genRef.current
    current.current = { ...p, busy: true, failed: false }
    setPages(current.current)
    p.next().then(
      page => {
        if (genRef.current !== gen) return
        setPages(q => ({
          items: [...q.items, ...page.items],
          next: page.next,
          busy: false,
          failed: false,
          pageCount: q.pageCount + 1,
        }))
      },
      // порция не пришла: next остаётся, LoadMore показывает Retry вместо тихого конца списка
      () => {
        if (genRef.current !== gen) return
        setPages(q => ({ ...q, busy: false, failed: true }))
      },
    )
  }, [])

  useEffect(() => {
    if (!loadAll || !pages.next || pages.busy || pages.failed || pages.pageCount >= maxPages) return
    loadMore()
  }, [loadAll, pages.next, pages.busy, pages.failed, pages.pageCount, maxPages, loadMore])

  const loadingAll = loadAll && !!pages.next && !pages.failed && pages.pageCount < maxPages
  return { items: pages.items, next: pages.next, hasMore: !!pages.next, busy: pages.busy, failed: pages.failed, loadingAll, loadMore }
}
