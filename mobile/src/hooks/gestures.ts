import { useCallback, useRef } from 'react'
import { coverColors } from '../utils/trackColors'

interface Sample { y: number; t: number }

interface DragState {
  id: number
  x: number
  y: number
  /** последние ~100 мс движения: скорость на отпускании считается по ним, а не по всему жесту */
  samples: Sample[]
  active: boolean | null
  /** жест взял потребитель (owns): прокрутку и бросок браузера гасим до конца касания */
  owned: boolean
}

function findTouch<T extends { identifier: number }>(list: ArrayLike<T>, id: number): T | undefined {
  for (let i = 0; i < list.length; i++) {
    if (list[i].identifier === id) return list[i]
  }
  return undefined
}

const VELOCITY_WINDOW = 100 // мс

interface DragHandlers {
  /** dy от точки касания, пока палец ведёт вертикально */
  onMove?: (dy: number) => void
  /** dy: итоговое смещение, velocity: px/мс в момент отпускания (минус = вверх). Скорость мгновенная:
   *  резкий рывок назад в конце жеста виден по знаку, даже если за весь жест палец ушёл далеко вниз */
  onEnd?: (dy: number, velocity: number) => void
  /** жест перехватила система (шторка, навигация): touchend не придёт, потребителю надо сбросить своё состояние */
  onCancel?: () => void
  /** Жест целиком наш (шторка, плеер), а не прокрутка: спрашивается один раз, при первом вертикальном сдвиге (dy его знак).
   *  true гасит touchmove у браузера до конца касания. Без этого Chrome считает жест прокруткой и на отпускании запускает
   *  fling, даже где прокручивать нечего, а следующий тап лишь останавливает его, без click: первый тап после смахивания
   *  плеера терялся. Хук тогда отдаёт ref, его надо повесить на элемент жеста */
  owns?: (dy: number) => boolean
}

/** Первый сдвиг дальше 8 px решает, вертикальный ли жест и чей он. Зовётся и нативным touchmove (он раньше React), и React */
function decide(st: DragState, p: { clientX: number; clientY: number }, owns?: (dy: number) => boolean) {
  const dx = p.clientX - st.x
  const dy = p.clientY - st.y
  if (st.active === null && Math.hypot(dx, dy) > 8) {
    st.active = Math.abs(dy) > Math.abs(dx)
    st.owned = st.active && !!owns?.(dy)
  }
  return dy
}

/** Вертикальный свайп: включается, только если жест явно вертикальный, горизонтальный скролл не ломает */
export function useVerticalDrag({ onMove, onEnd, onCancel, owns }: DragHandlers) {
  const s = useRef<DragState | null>(null)
  const ownsRef = useRef(owns)
  ownsRef.current = owns
  // React слушает touchmove пассивно, отменить прокрутку можно только своим слушателем. Он должен стоять до касания:
  // добавленный в touchstart Chrome уже не ждёт, touchmove приходят неотменяемыми
  const ref = useCallback((el: HTMLElement | null) => {
    if (!el) return
    const block = (e: TouchEvent) => {
      const st = s.current
      if (!st || !e.cancelable) return
      const p = findTouch(e.touches, st.id) ?? e.touches[0]
      if (!p) return
      decide(st, p, ownsRef.current)
      if (st.owned) e.preventDefault()
    }
    el.addEventListener('touchmove', block, { passive: false })
    return () => el.removeEventListener('touchmove', block)
  }, [])
  return {
    ...(owns && { ref }),
    onTouchStart(e: React.TouchEvent) {
      // второе касание (соскользнула ладонь или второй палец) не сбрасывает текущий жест
      if (s.current && e.touches.length > 1) return
      const p = e.changedTouches[0] ?? e.touches[0]
      if (!p) return
      s.current = { id: p.identifier, x: p.clientX, y: p.clientY, samples: [{ y: p.clientY, t: e.timeStamp }], active: null, owned: false }
    },
    onTouchMove(e: React.TouchEvent) {
      const st = s.current
      if (!st) return
      const p = findTouch(e.touches, st.id)
      if (!p) return
      const dy = decide(st, p, owns)
      if (!st.active) return
      st.samples.push({ y: p.clientY, t: e.timeStamp })
      while (st.samples.length > 2 && e.timeStamp - st.samples[0].t > VELOCITY_WINDOW) st.samples.shift()
      onMove?.(dy)
    },
    onTouchEnd(e: React.TouchEvent) {
      const st = s.current
      if (!st) return
      // отпустили другой палец, а ведущий еще на экране
      if (e.touches.length > 0 && findTouch(e.touches, st.id)) return
      s.current = null
      if (!st.active) return
      const first = st.samples[0]
      const last = st.samples[st.samples.length - 1]
      // палец постоял перед отпусканием: это не бросок
      const velocity = e.timeStamp - last.t > VELOCITY_WINDOW ? 0 : (last.y - first.y) / Math.max(1, last.t - first.t)
      onEnd?.(last.y - st.y, velocity)
    },
    onTouchCancel(e: React.TouchEvent) {
      const st = s.current
      if (!st) return
      if (e.touches.length > 0 && findTouch(e.touches, st.id)) return
      s.current = null
      onCancel?.()
    },
  }
}

/** Заранее читает цвет обложки (utils/trackColors кэширует): меню откроется уже подкрашенным */
export const warmCover = (cover?: string) => { if (cover) coverColors(cover) }

/** Долгий тап: Chrome на Android сам шлёт contextmenu, остаётся перехватить и дать отклик вибрацией */
export function longPress(handler: () => void, cover?: string) {
  return {
    // цвет обложки для меню считаем с касания: пока палец держат, он успевает прийти раньше открытия
    onPointerDown: () => { warmCover(cover) },
    onContextMenu(e: React.MouseEvent) {
      e.preventDefault()
      e.stopPropagation()
      navigator.vibrate?.(12)
      handler()
    },
  }
}

interface SwipeHandlers {
  /** dx от точки касания, пока палец ведёт горизонтально; зовётся на каждый touchmove, без перерисовок React */
  onMove: (dx: number) => void
  /** dx: итоговое смещение, velocity: px/мс в момент отпускания (минус = влево) */
  onEnd: (dx: number, velocity: number) => void
  /** жест перехватила система: touchend не придёт */
  onCancel?: () => void
}

interface SwipeState { id: number; x: number; y: number; samples: { x: number; t: number }[]; h: boolean | null }

/** Первый сдвиг дальше 8 px решает, горизонтальный ли жест. Зовётся и нативным touchmove (он раньше React), и React */
function lockHorizontal(st: SwipeState, p: { clientX: number; clientY: number }) {
  const dx = p.clientX - st.x
  if (st.h === null && Math.hypot(dx, p.clientY - st.y) > 8) st.h = Math.abs(dx) > Math.abs(p.clientY - st.y)
  return dx
}

/** Горизонтальный свайп с ведением за пальцем. Включается, только если жест явно горизонтальный: вертикальный
 *  (прокрутка страницы, закрытие плеера) не перехватывает. dragged() гасит click, пришедший после свайпа.
 *  ref вешается на элемент жеста: горизонтальный жест гасит touchmove у браузера, как owns в useVerticalDrag,
 *  иначе бросок оставляет fling и следующий тап (play, строка) теряется */
export function useHorizontalSwipe({ onMove, onEnd, onCancel }: SwipeHandlers) {
  const s = useRef<SwipeState | null>(null)
  const moved = useRef(false)
  const ref = useCallback((el: HTMLElement | null) => {
    if (!el) return
    const block = (e: TouchEvent) => {
      const st = s.current
      if (!st || !e.cancelable) return
      const p = findTouch(e.touches, st.id) ?? e.touches[0]
      if (!p) return
      lockHorizontal(st, p)
      if (st.h) e.preventDefault()
    }
    el.addEventListener('touchmove', block, { passive: false })
    return () => el.removeEventListener('touchmove', block)
  }, [])
  return {
    ref,
    dragged: () => { const m = moved.current; moved.current = false; return m },
    handlers: {
      onTouchStart(e: React.TouchEvent) {
        if (s.current && e.touches.length > 1) return
        const p = e.changedTouches[0] ?? e.touches[0]
        if (!p) return
        s.current = { id: p.identifier, x: p.clientX, y: p.clientY, samples: [{ x: p.clientX, t: e.timeStamp }], h: null }
        moved.current = false
      },
      onTouchMove(e: React.TouchEvent) {
        const st = s.current
        if (!st) return
        const p = findTouch(e.touches, st.id)
        if (!p) return
        const dx = lockHorizontal(st, p)
        if (!st.h) return
        moved.current = true
        st.samples.push({ x: p.clientX, t: e.timeStamp })
        while (st.samples.length > 2 && e.timeStamp - st.samples[0].t > VELOCITY_WINDOW) st.samples.shift()
        onMove(dx)
      },
      onTouchEnd(e: React.TouchEvent) {
        const st = s.current
        if (!st) return
        if (e.touches.length > 0 && findTouch(e.touches, st.id)) return
        s.current = null
        if (!st.h) return
        const first = st.samples[0]
        const last = st.samples[st.samples.length - 1]
        const velocity = e.timeStamp - last.t > VELOCITY_WINDOW ? 0 : (last.x - first.x) / Math.max(1, last.t - first.t)
        onEnd(last.x - st.x, velocity)
      },
      onTouchCancel(e: React.TouchEvent) {
        const st = s.current
        if (!st) return
        if (e.touches.length > 0 && findTouch(e.touches, st.id)) return
        const h = st.h
        s.current = null
        if (h) onCancel?.()
      },
    },
  }
}
