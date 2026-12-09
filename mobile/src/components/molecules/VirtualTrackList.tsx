import { useLayoutEffect, useRef, useState } from 'react'
import { usePageHidden } from '../../hooks/pageVisibility'
import { computeVirtualWindow, type VirtualWindow } from '../../utils/virtualList'

export const TRACK_ROW_HEIGHT = 64
const VIRTUALIZE_THRESHOLD = 50
const DEFAULT_OVERSCAN = 8

interface Props<T> {
  items: readonly T[]
  rowHeight?: number
  overscan?: number
  /** Внешний скролл-контейнер; если не передан, используется ближайший [data-scroll] */
  scrollContainerRef?: React.RefObject<HTMLElement | null>
  renderItem: (item: T, index: number) => React.ReactNode
}

/**
 * Оконный рендер длинных списков треков фиксированной высоты:
 * в DOM держится только видимая область + небольшой overscan вместо тысяч узлов.
 */
export function VirtualTrackList<T>({
  items,
  rowHeight = TRACK_ROW_HEIGHT,
  overscan = DEFAULT_OVERSCAN,
  scrollContainerRef,
  renderItem,
}: Props<T>) {
  const hidden = usePageHidden()
  const hostRef = useRef<HTMLDivElement>(null)
  const shouldVirtualize = items.length > VIRTUALIZE_THRESHOLD
  const [win, setWin] = useState<VirtualWindow>(() =>
    computeVirtualWindow({
      scrollTop: 0,
      viewportHeight: typeof window !== 'undefined' ? window.innerHeight : 800,
      listOffsetTop: 0,
      itemCount: items.length,
      rowHeight,
      overscan,
    }),
  )

  useLayoutEffect(() => {
    if (!shouldVirtualize || hidden) return
    const host = hostRef.current
    if (!host) return
    const scroller = scrollContainerRef?.current ?? host.closest<HTMLElement>('[data-scroll]')
    if (!scroller) return

    let raf = 0
    const measureOffsetTop = () => {
      if (scroller === host.parentElement) return host.offsetTop
      const scrollerRect = scroller.getBoundingClientRect()
      const hostRect = host.getBoundingClientRect()
      return Math.max(0, hostRect.top - scrollerRect.top + scroller.scrollTop)
    }

    const update = () => {
      raf = 0
      const viewportHeight = scroller.clientHeight || window.innerHeight || 800
      const next = computeVirtualWindow({
        scrollTop: scroller.scrollTop,
        viewportHeight,
        listOffsetTop: measureOffsetTop(),
        itemCount: items.length,
        rowHeight,
        overscan,
      })
      setWin(prev =>
        prev.start === next.start && prev.end === next.end && prev.totalHeight === next.totalHeight
          ? prev
          : next,
      )
    }

    const schedule = () => {
      if (!raf) raf = requestAnimationFrame(update)
    }

    update()
    scroller.addEventListener('scroll', schedule, { passive: true })
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(schedule) : null
    ro?.observe(scroller)

    return () => {
      if (raf) cancelAnimationFrame(raf)
      scroller.removeEventListener('scroll', schedule)
      ro?.disconnect()
    }
  }, [shouldVirtualize, hidden, items.length, rowHeight, overscan, scrollContainerRef])

  if (!shouldVirtualize) {
    return <>{items.map((item, i) => renderItem(item, i))}</>
  }

  const start = Math.min(win.start, items.length)
  const end = Math.min(Math.max(start, win.end), items.length)
  const totalHeight = items.length * rowHeight
  const topOffset = start * rowHeight

  return (
    <div ref={hostRef} style={{ position: 'relative', height: totalHeight }}>
      <div style={{ position: 'absolute', top: 0, left: 0, right: 0, transform: `translateY(${topOffset}px)` }}>
        {items.slice(start, end).map((item, offset) => renderItem(item, start + offset))}
      </div>
    </div>
  )
}
