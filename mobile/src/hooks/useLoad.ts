import { useCallback, useEffect, useRef, useState } from 'react'
import { useOnline } from './useOnline'
import type { Page } from '../types'
import { t } from '../i18n'

// Кэш страниц на время сессии: назад по стеку открывается мгновенно
const cache = new Map<string, unknown>()

interface CachedPages<T> {
  firstRef: Page<T>
  items: T[]
  next?: Page<T>['next']
  pageCount: number
}

// Кэш уже подгруженных страниц (например, 4000 лайков), чтобы повторный вход не качал все с нуля
const pagesCache = new Map<string, CachedPages<unknown>>()

export function clearPagesCache(key?: string): void {
  if (key) pagesCache.delete(key)
  else pagesCache.clear()
}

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

  const reload = useCallback(() => {
    if (key) {
      cache.delete(key)
      pagesCache.delete(key)
    }
    setNonce(n => n + 1)
  }, [key])
  return { ...state, reload }
}

interface PagesState<T> {
  items: T[]
  next?: Page<T>['next']
  busy: boolean
  failed: boolean
  pageCount: number
}

function resolveInitialPages<T>(first: Page<T> | undefined, cacheKey?: string): PagesState<T> {
  if (!first) return { items: [], busy: false, failed: false, pageCount: 0 }
  if (cacheKey) {
    const cached = pagesCache.get(cacheKey) as CachedPages<T> | undefined
    if (cached && cached.firstRef === first) {
      return {
        items: cached.items,
        next: cached.next,
        busy: false,
        failed: false,
        pageCount: cached.pageCount,
      }
    }
  }
  return { items: first.items, next: first.next, busy: false, failed: false, pageCount: 1 }
}

/** Накопление страниц Page<T> для бесконечной прокрутки (с кэшированием сессии и опциональной автодогрузкой) */
export function usePages<T>(
  first: Page<T> | undefined,
  opts?: { cacheKey?: string; loadAll?: boolean; maxPages?: number; paused?: boolean },
) {
  const maxPages = opts?.maxPages ?? 50
  const loadAll = !!opts?.loadAll
  const paused = !!opts?.paused
  const cacheKey = opts?.cacheKey

  const [pages, setPages] = useState<PagesState<T>>(() => resolveInitialPages(first, cacheKey))
  // запрос уходит вне функции-обновлятора: в StrictMode её вызывают дважды
  const current = useRef(pages)
  current.current = pages
  const genRef = useRef(0)
  const inFlightRef = useRef(false)
  const firstRef = useRef(first)
  firstRef.current = first
  const cacheKeyRef = useRef(cacheKey)
  cacheKeyRef.current = cacheKey
  const prevInitRef = useRef<{ first: Page<T> | undefined; cacheKey: string | undefined }>({ first, cacheKey })

  useEffect(() => {
    // На первом маунте начальное состояние уже вычислено в useState initializer
    if (prevInitRef.current.first === first && prevInitRef.current.cacheKey === cacheKey) return
    prevInitRef.current = { first, cacheKey }
    genRef.current += 1
    inFlightRef.current = false
    const initial = resolveInitialPages(first, cacheKey)
    current.current = initial
    setPages(initial)
  }, [first, cacheKey])

  useEffect(() => () => {
    genRef.current += 1
    inFlightRef.current = false
  }, [])

  const loadMore = useCallback((silent = false) => {
    const p = current.current
    if (!p.next || p.busy || inFlightRef.current) return
    const gen = genRef.current
    inFlightRef.current = true
    if (!silent) {
      current.current = { ...p, busy: true, failed: false }
      setPages(current.current)
    }
    p.next().then(
      page => {
        if (genRef.current !== gen) return
        inFlightRef.current = false
        setPages(q => {
          const updated: PagesState<T> = {
            items: [...q.items, ...page.items],
            next: page.next,
            busy: false,
            failed: false,
            pageCount: q.pageCount + 1,
          }
          current.current = updated
          const key = cacheKeyRef.current
          const base = firstRef.current
          if (key && base) {
            pagesCache.set(key, {
              firstRef: base,
              items: updated.items,
              next: updated.next,
              pageCount: updated.pageCount,
            })
          }
          return updated
        })
      },
      // порция не пришла: next остаётся, LoadMore показывает Retry вместо тихого конца списка
      () => {
        if (genRef.current !== gen) return
        inFlightRef.current = false
        setPages(q => {
          const updated = { ...q, busy: false, failed: true }
          current.current = updated
          return updated
        })
      },
    )
  }, [])

  useEffect(() => {
    if (!loadAll || paused || !pages.next || pages.busy || inFlightRef.current || pages.failed || pages.pageCount >= maxPages) return
    // В режиме автодогрузки не дергаем лишний промежуточный рендер busy=true на каждой из 40 страниц
    loadMore(true)
  }, [loadAll, paused, pages.next, pages.busy, pages.failed, pages.pageCount, maxPages, loadMore])

  const loadingAll = loadAll && !paused && !!pages.next && !pages.failed && pages.pageCount < maxPages
  return {
    items: pages.items,
    next: pages.next,
    hasMore: !!pages.next,
    busy: pages.busy || inFlightRef.current,
    failed: pages.failed,
    loadingAll,
    loadMore: useCallback(() => loadMore(false), [loadMore]),
  }
}
