import { useLayoutEffect, useRef, useState } from 'react'
import styles from './Marquee.module.css'

const GAP = 48
const SPEED = 50 // px/с

/** Бегущая строка: крутится только если текст не влез; вторая копия нужна для бесшовного круга */
export function Marquee({ text, className, onClick }: { text: string; className?: string; onClick?: () => void }) {
  const box = useRef<HTMLDivElement>(null)
  const [shift, setShift] = useState(0)
  useLayoutEffect(() => {
    const el = box.current!
    const first = el.querySelector('span')!
    const measure = () => {
      if (el.closest('[data-moving]')) return
      // поля коробки заняты под затухание краев, текст живет между ними
      const pad = parseFloat(getComputedStyle(el).paddingLeft)
      setShift(first.offsetWidth > el.clientWidth - 2 * pad ? first.offsetWidth + GAP : 0)
    }
    measure()
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    ro.observe(first)
    return () => ro.disconnect()
  }, [text])
  return (
    <div ref={box} data-marquee className={`${styles.marquee} ${shift ? styles.on : ''} ${className ?? ''}`} onClick={onClick}>
      <div
        className={shift ? styles.track : undefined}
        style={shift ? { gap: GAP, '--shift': `${-shift}px`, animationDuration: `${shift / SPEED / 0.85}s` } as React.CSSProperties : undefined}
      >
        <span>{text}</span>
        {shift > 0 && <span aria-hidden>{text}</span>}
      </div>
    </div>
  )
}
