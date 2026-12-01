import { useRef, useState } from 'react'
import { RefreshCw } from 'lucide-react'
import { useVerticalDrag } from '../../hooks/gestures'
import styles from './PullToRefresh.module.css'

const THRESHOLD = 72
const MAX_PULL = 120
// сопротивление: чем дальше тянут, тем медленнее идёт индикатор
const resist = (dy: number) => Math.min(MAX_PULL, dy * 0.5)

/** Потянуть вниз у самого верха страницы: индикатор выезжает из-под шапки, отпускание за порогом перезагружает */
export function PullToRefresh({ busy, onRefresh, children }: { busy: boolean; onRefresh: () => void; children: React.ReactNode }) {
  const ref = useRef<HTMLDivElement>(null)
  // жест считается, только если начался, когда страница уже прокручена к самому верху
  const armed = useRef(false)
  const [pull, setPull] = useState(0)
  const drag = useVerticalDrag({
    onMove: dy => { if (armed.current) setPull(dy > 0 ? resist(dy) : 0) },
    onEnd: dy => {
      if (armed.current && !busy && resist(dy) >= THRESHOLD) onRefresh()
      armed.current = false
      setPull(0)
    },
    onCancel: () => {
      armed.current = false
      setPull(0)
    },
  })
  const offset = pull || (busy ? 60 : 0)
  return (
    <div
      ref={ref}
      className={styles.wrap}
      {...drag}
      onTouchStart={e => {
        if (e.touches.length <= 1) armed.current = (ref.current?.closest('[data-scroll]')?.scrollTop ?? 1) < 1
        drag.onTouchStart(e)
      }}
      // жест перехватила система (шторка, навигация): touchend не придёт, индикатор иначе зависнет
      onTouchCancel={() => { armed.current = false; setPull(0) }}
    >
      <div
        className={`${styles.indicator} ${pull ? '' : styles.settle}`}
        style={{ transform: `translate(-50%, ${offset - 48}px)`, opacity: offset ? 1 : 0 }}
      >
        <RefreshCw
          size={20}
          className={busy ? styles.spin : ''}
          style={busy ? undefined : { transform: `rotate(${pull * 3}deg)`, opacity: pull >= THRESHOLD ? 1 : 0.6 }}
        />
      </div>
      {children}
    </div>
  )
}
