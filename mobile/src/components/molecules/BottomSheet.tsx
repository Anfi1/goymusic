import { useCallback, useEffect, useRef } from 'react'
import { createPortal } from 'react-dom'
import { useVerticalDrag } from '../../hooks/gestures'
import { coverColors, knownColors } from '../../utils/trackColors'
import styles from './BottomSheet.module.css'

interface Props {
  /** false запускает анимацию закрытия, по её концу вызывается onExited; без open шторка просто снимается родителем */
  open?: boolean
  onClose: () => void
  onExited?: () => void
  /** обложка того, о чём шторка (трек, альбом): её цвет слегка подкрашивает верх */
  cover?: string
  children: React.ReactNode
}

export function BottomSheet({ open = true, onClose, onExited, cover, children }: Props) {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (cover) coverColors(cover).then(c => { if (c) ref.current?.style.setProperty('--tint', c[0]) })
  }, [cover])
  const fromTop = useRef(true)
  const drag = useVerticalDrag({
    owns: dy => {
      fromTop.current &&= dy > 0
      return fromTop.current
    },
    onMove: dy => {
      // тянем шторку, только если жест начался у верха содержимого, иначе это прокрутка списка
      if (!fromTop.current) return
      const el = ref.current!
      el.style.transition = 'none'
      el.style.transform = `translateY(${Math.max(0, dy)}px)`
    },
    onEnd: (dy, velocity) => {
      const el = ref.current!
      el.style.transition = ''
      if (fromTop.current && dy > 0 && (dy > el.offsetHeight / 4 || velocity > 0.5)) return onClose()
      fromTop.current = false
      el.style.transform = ''
    },
    // жест перехватила система (шторка, навигация): touchend не придёт, а transform остался бы на середине
    onCancel: () => {
      fromTop.current = false
      const el = ref.current!
      el.style.transition = ''
      el.style.transform = ''
    },
  })
  const setRef = useCallback((el: HTMLDivElement | null) => {
    ref.current = el
    return drag.ref?.(el)
  }, [drag.ref])

  // в body: внутри контейнера с transform (плеер во время перехода к очереди) fixed считается от него и шторку обрезает
  return createPortal(
    <div className={`${styles.overlay} ${open ? '' : styles.out}`} onClick={onClose}>
      <div
        className={`${styles.sheet} ${open ? '' : styles.out}`}
        style={{ '--tint': cover && knownColors(cover)?.[0] } as React.CSSProperties}
        onClick={e => e.stopPropagation()}
        onAnimationEnd={e => { if (!open && e.target === e.currentTarget) onExited?.() }}
        {...drag}
        ref={setRef}
        onTouchStart={e => { if (e.touches.length <= 1) fromTop.current = ref.current!.scrollTop < 1; drag.onTouchStart(e) }}
      >
        <div className={styles.handle} />
        {children}
      </div>
    </div>,
    document.body,
  )
}

export function SheetAction({ icon, label, onClick }: { icon: React.ReactNode; label: string; onClick: () => void }) {
  return (
    <button className={styles.action} onClick={onClick}>
      {icon}
      <span>{label}</span>
    </button>
  )
}
