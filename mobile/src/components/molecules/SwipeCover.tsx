import { useCallback, useEffect, useLayoutEffect, useRef } from 'react'
import { Cover } from '../atoms/Cover'
import { current, jump, next, usePlayer } from '../../api/player'
import { useHorizontalSwipe } from '../../hooks/gestures'
import type { Track } from '../../types'
import styles from './SwipeCover.module.css'

// соседняя обложка стоит за краем экрана дальше своей тени (у обложек она до 70 px): иначе тени соседей
// темнили края экрана рядом с обложкой. Тот же отступ в .slide (SwipeCover.module.css)
const GAP = 72
const DURATION = 300

/** Свайп доводится до конца, если ушёл дальше четверти обложки или брошен в ту же сторону */
function shouldCommit(dx: number, velocity: number, width: number) {
  const flung = Math.abs(dx) > 20 && Math.abs(velocity) > 0.4 && Math.sign(velocity) === Math.sign(dx)
  return flung || Math.abs(dx) > width / 4
}

function preload(t: Track | undefined) {
  if (!t?.thumbnail) return
  const img = new Image()
  img.referrerPolicy = 'no-referrer'
  img.src = t.thumbnail
}

interface Props {
  /** размер и состояние обложки (пауза, загрузка), как у прежней обёртки */
  className?: string
  coverClassName?: string
  onClick?: () => void
}

/** Обложка текущего трека лентой: свайп влево/вправо листает на следующий/предыдущий, соседняя обложка въезжает
 *  от края экрана вслед за пальцем. Смена трека кнопками или концом трека едет так же */
export function SwipeCover({ className = '', coverClassName = '', onClick }: Props) {
  const { queue, index } = usePlayer()
  const root = useRef<HTMLDivElement>(null)
  const strip = useRef<HTMLDivElement>(null)
  // свайп доехал и ждёт смены трека: новая раскладка встанет в 0 без анимации, в том же кадре
  const committed = useRef(false)
  // масштаб обложки на время жеста (на паузе она уменьшена), чтобы лента шла вровень с пальцем
  const scale = useRef(0)
  const cur = queue[index] as Track | undefined
  const before = queue[index - 1] as Track | undefined
  const after = queue[index + 1] as Track | undefined
  const id = cur?.videoId

  const move = (x: number, animate: boolean) => {
    const el = strip.current
    if (!el) return
    el.classList.toggle(styles.instant, !animate)
    el.style.transform = x ? `translateX(${x}px)` : ''
  }
  const dist = () => (root.current!.offsetWidth + innerWidth) / 2 + GAP

  const commit = (dir: 1 | -1) => {
    navigator.vibrate?.(10)
    committed.current = true
    move(-dir * dist(), true)
    const from = id, i = index
    setTimeout(() => {
      // за время анимации трек мог смениться сам (кончился), тогда листать уже не от чего.
      // prev() не годится: после 3 секунд он перематывает текущий трек, а на экране уже предыдущая обложка
      if (current()?.videoId === from) {
        if (dir > 0) next()
        else jump(i - 1)
      }
      // load() меняет индекс синхронно; не сменился (трек не загрузился): лента возвращается
      if (current()?.videoId === from) {
        committed.current = false
        move(0, true)
      }
    }, DURATION)
  }

  const swipe = useHorizontalSwipe({
    onMove: dx => {
      if (committed.current) return
      const el = root.current!
      scale.current ||= el.getBoundingClientRect().width / el.offsetWidth || 1
      const x = dx / scale.current
      // в сторону, где соседа нет, лента тянется резиной
      move((x < 0 ? after : before) ? x : x / 3, false)
    },
    onEnd: (dx, velocity) => {
      const x = dx / (scale.current || 1)
      scale.current = 0
      if (committed.current) return
      const dir = x < 0 ? 1 : -1
      if ((dir > 0 ? after : before) && shouldCommit(x, velocity, root.current!.offsetWidth)) commit(dir)
      else move(0, true)
    },
    onCancel: () => {
      scale.current = 0
      if (!committed.current) move(0, true)
    },
  })

  // смена трека: после свайпа лента уже стоит на новой обложке, иначе старая уезжает в ту же сторону, что при свайпе
  const shown = useRef(id)
  useLayoutEffect(() => {
    const was = shown.current
    shown.current = id
    if (was === id || !strip.current) return
    if (committed.current) {
      committed.current = false
      return move(0, false)
    }
    const dir = before?.videoId === was ? 1 : after?.videoId === was ? -1 : 0
    if (!dir) return move(0, false)
    // старая обложка теперь соседняя: ставим ленту так, чтобы она была по центру, и уводим в 0
    move(dir * dist(), false)
    strip.current.getBoundingClientRect()
    move(0, true)
  }, [id])

  // соседей не видно (за краем экрана), и lazy-картинка в них сама не грузится до показа: тянем в кэш заранее
  useEffect(() => { preload(before); preload(after) }, [before?.thumbnail, after?.thumbnail])

  const setRootRef = useCallback((el: HTMLDivElement | null) => {
    root.current = el
    return swipe.ref(el)
  }, [swipe.ref])

  if (!cur) return null
  const slides = [before, cur, after]
  return (
    <div ref={setRootRef} className={`${styles.root} ${className}`} onClick={() => { if (!swipe.dragged()) onClick?.() }} {...swipe.handlers}>
      <div className={styles.clip}>
        <div ref={strip} className={styles.strip}>
          {slides.map((t, i) => t && (
            // тот же трек и как сосед, и как текущий: один и тот же элемент, при смене индекса картинка не перезагружается
            <div
              key={slides.findIndex(s => s?.videoId === t.videoId) === i ? t.videoId : `${t.videoId}:${i}`}
              className={styles.slide}
              style={{ '--i': i - 1 } as React.CSSProperties}
            >
              <Cover src={t.thumbnail} className={coverClassName} />
            </div>
          ))}
        </div>
      </div>
    </div>
  )
}

if (import.meta.env.DEV) {
  console.assert(shouldCommit(-100, 0, 300), 'дальше четверти: листаем')
  console.assert(!shouldCommit(-60, 0, 300), 'короткий без броска: назад')
  console.assert(shouldCommit(-40, -0.8, 300), 'бросок: листаем')
  console.assert(!shouldCommit(-40, 0.8, 300), 'рывок обратно: назад')
  console.assert(!shouldCommit(-10, -2, 300), 'дрожь пальца не бросок')
}
