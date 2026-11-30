import { useLayoutEffect, useRef, useState } from 'react'
import { Clock, X } from 'lucide-react'
import { BottomSheet } from './BottomSheet'
import { clampLoop, parseTime } from '../../api/player'
import { fmtTime } from '../../utils/format'
import { t } from '../../i18n'
import styles from './SeekBar.module.css'

type Loop = { a: number; b: number }
type Edge = 'a' | 'b'

interface Props {
  time: number
  duration: number
  onSeek: (seconds: number) => void
  className?: string
  /** тонкая полоса без времени под ней: ползунок кружок в кружке, над ним подсказка, куда перемотаешь */
  compact?: boolean
  /** A-B отрезок: рисуется на полосе, края тянутся пальцем; долгое нажатие без отрезка отдаёт секунду под пальцем,
   *  с отрезком открывает шторку точного ввода (её же открывает тап по плашке) */
  loop?: Loop | null
  onLongPress?: (seconds: number) => void
  onLoopChange?: (a: number, b: number) => void
  onClearLoop?: () => void
}

const LONG_PRESS_MS = 500
const LONG_PRESS_SLOP = 10

/** Полоса перемотки с временем: пока палец тянет ползунок, позиция своя, перемотка уходит на отпускании */
export function SeekBar({ time, duration, onSeek, className = '', compact, loop, onLongPress, onLoopChange, onClearLoop }: Props) {
  const [sheet, setSheet] = useState(false)
  const [drag, setDrag] = useState<number | null>(null)
  const value = drag ?? time
  const frac = duration ? Math.min(1, value / duration) : 0
  // WebView шлёт запоздалый change уже после touchend со старой позицией: React-овский onChange ловит и его,
  // drag залипал, и полоса застывала. Поэтому слушаем только input: он бывает лишь от пользователя
  const dragging = useRef(false)
  const pending = useRef<number | null>(null)
  // после долгого нажатия палец ещё лежит на полосе: его сдвиги перемоткой быть не должны
  const suppress = useRef(false)
  const press = useRef<{ timer: ReturnType<typeof setTimeout>; x: number } | null>(null)
  const start = () => { dragging.current = true; suppress.current = false }
  const cancelPress = () => { clearTimeout(press.current?.timer); press.current = null }
  const startPress = (e: React.TouchEvent<HTMLInputElement>) => {
    cancelPress()
    if (!onLongPress || !duration) return
    const x = e.touches[0].clientX
    const r = e.currentTarget.getBoundingClientRect()
    press.current = {
      x,
      timer: setTimeout(() => {
        press.current = null
        suppress.current = true
        dragging.current = false
        pending.current = null
        setDrag(null)
        navigator.vibrate?.(15)
        if (loop && onLoopChange) setSheet(true)
        else onLongPress(Math.max(0, Math.min(1, (x - r.left) / r.width)) * duration)
      }, LONG_PRESS_MS),
    }
  }
  const movePress = (e: React.TouchEvent) => {
    if (press.current && Math.abs(e.touches[0].clientX - press.current.x) > LONG_PRESS_SLOP) cancelPress()
  }
  const change = (v: number) => {
    if (suppress.current) return
    // без пальца (клавиатура, TalkBack) перематываем сразу
    if (!dragging.current) return onSeek(v)
    pending.current = v
    setDrag(v)
  }
  const commit = () => {
    if (!dragging.current) return
    dragging.current = false
    if (pending.current != null) onSeek(pending.current)
    pending.current = null
    setDrag(null)
  }
  const input = useRef<HTMLInputElement>(null)
  // React ставит value раньше max, и range откатывается в середину диапазона; дожимаем вручную
  useLayoutEffect(() => { if (input.current) input.current.value = String(value) })

  // края отрезка тянутся поверх полосы: свой захват пальца, перемотки нет, отрезок уходит наверх на отпускании.
  // ref рядом со state: pointerup может прийти раньше рендера после последнего move
  const bar = useRef<HTMLDivElement>(null)
  const [edge, setEdgeState] = useState<(Loop & { which: Edge }) | null>(null)
  const edgeRef = useRef(edge)
  const setEdge = (v: typeof edge) => { edgeRef.current = v; setEdgeState(v) }
  const shown = edge ?? loop
  const edgeHandlers = (which: Edge) => ({
    onPointerDown: (e: React.PointerEvent<HTMLDivElement>) => {
      if (!loop || !duration) return
      e.stopPropagation()
      e.currentTarget.setPointerCapture(e.pointerId)
      setEdge({ ...loop, which })
    },
    onPointerMove: (e: React.PointerEvent) => {
      const cur = edgeRef.current
      if (!cur) return
      // те же поля 7px, что у отрезка: край идёт ровно под пальцем
      const r = bar.current!.getBoundingClientRect()
      const at = Math.max(0, Math.min(1, (e.clientX - r.left - 7) / (r.width - 14))) * duration
      const next = which === 'a' ? clampLoop(at, cur.b, duration, 'b') : clampLoop(cur.a, at, duration, 'a')
      setEdge({ ...next, which })
    },
    onPointerUp: () => {
      const cur = edgeRef.current
      if (cur) onLoopChange?.(cur.a, cur.b)
      setEdge(null)
    },
    onPointerCancel: () => setEdge(null),
    // свайпы плеера (закрытие, прокрутка к очереди) этот палец не получают
    onTouchStart: (e: React.TouchEvent) => e.stopPropagation(),
    onTouchMove: (e: React.TouchEvent) => e.stopPropagation(),
  })
  const edgePos = (s: number) => ({ '--e': s / duration } as React.CSSProperties)

  return (
    <div
      className={`${compact ? `${styles.compact} ${drag != null ? styles.held : ''}` : ''} ${className}`}
      style={{ '--f': frac } as React.CSSProperties}
    >
      <div ref={bar} className={styles.bar}>
        {shown && duration > 0 && <>
          <div className={styles.loop} style={{ '--la': shown.a / duration, '--lb': shown.b / duration } as React.CSSProperties} />
          {(['a', 'b'] as const).map(w => (
            <div
              key={w}
              className={`${styles.edge} ${edge?.which === w ? styles.edgeHeld : ''}`}
              style={edgePos(shown[w])}
              aria-hidden
              {...edgeHandlers(w)}
            />
          ))}
          {edge && <div className={`${styles.tip} ${styles.edgeTip}`} style={edgePos(edge[edge.which])}>{fmtTime(edge[edge.which])}</div>}
        </>}
        <input
          ref={input}
          className={styles.range}
          type="range"
          min={0}
          max={duration || 1}
          step={0.5}
          value={value}
          onInput={e => change(+e.currentTarget.value)}
          onChange={() => {}}
          onPointerDown={start}
          onTouchStart={e => { start(); startPress(e) }}
          onTouchMove={movePress}
          onPointerUp={commit}
          onTouchEnd={() => { cancelPress(); commit() }}
          onTouchCancel={() => { cancelPress(); commit() }}
          aria-label={t('Seek')}
        />
      </div>
      {compact ? drag != null && <div className={styles.tip}>{fmtTime(drag)}</div> : (
        <div className={styles.times}>
          <span>{fmtTime(value)}</span>
          {shown && (
            <span className={styles.chip}>
              <button className={styles.chipText} onClick={() => onLoopChange && setSheet(true)} aria-label={t('Edit loop')}>
                {t('Loop {a} to {b}', { a: fmtTime(shown.a), b: fmtTime(shown.b) })}
              </button>
              <button className={styles.chipClear} onClick={onClearLoop} aria-label={t('Clear loop')}><X size={12} /></button>
            </span>
          )}
          <span>{fmtTime(duration)}</span>
        </div>
      )}
      {sheet && loop && onLoopChange && (
        <LoopSheet loop={loop} time={time} onApply={onLoopChange} onClear={() => onClearLoop?.()} onClose={() => setSheet(false)} />
      )}
    </div>
  )
}

/** Точный ввод краёв: поля m:ss и кнопка «сейчас» у каждого. Отрезок применяется кнопкой или Enter */
function LoopSheet({ loop, time, onApply, onClear, onClose }: {
  loop: Loop
  time: number
  onApply: (a: number, b: number) => void
  onClear: () => void
  onClose: () => void
}) {
  const [text, setText] = useState({ a: fmtTime(loop.a), b: fmtTime(loop.b) })
  // нетронутое поле держит точное значение: fmtTime отбрасывает доли секунды
  const value = (w: Edge) => text[w] === fmtTime(loop[w]) ? loop[w] : parseTime(text[w])
  const a = value('a')
  const b = value('b')
  const apply = () => {
    if (a == null || b == null) return
    // перепутанные края меняем местами, обрезку по треку делает плеер
    onApply(Math.min(a, b), Math.max(a, b))
    onClose()
  }
  const field = (w: Edge, label: string, nowLabel: string) => (
    <div className={styles.field}>
      <label className={styles.fieldLabel} htmlFor={`loop-${w}`}>{label}</label>
      <input
        id={`loop-${w}`}
        className={(w === 'a' ? a : b) == null ? styles.invalid : ''}
        value={text[w]}
        inputMode="decimal"
        enterKeyHint="done"
        placeholder="0:00"
        aria-invalid={(w === 'a' ? a : b) == null}
        onChange={e => setText({ ...text, [w]: e.target.value })}
      />
      <button type="button" className={styles.now} onClick={() => setText({ ...text, [w]: fmtTime(time) })} aria-label={nowLabel}>
        <Clock size={16} />
        {t('Now')}
      </button>
    </div>
  )
  return (
    <BottomSheet onClose={onClose}>
      <form onSubmit={e => { e.preventDefault(); apply() }}>
        <div className={styles.sheetTitle}>{t('A-B loop')}</div>
        {field('a', t('Start'), t('Set start to now'))}
        {field('b', t('End'), t('Set end to now'))}
        <div className={styles.sheetButtons}>
          <button type="button" className={styles.remove} onClick={() => { onClear(); onClose() }}>{t('Remove loop')}</button>
          <button type="submit" className={styles.apply} disabled={a == null || b == null}>{t('Apply')}</button>
        </div>
      </form>
    </BottomSheet>
  )
}
