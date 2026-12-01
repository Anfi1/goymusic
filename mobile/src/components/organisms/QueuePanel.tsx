import { memo, useState } from 'react'
import { Equal } from 'lucide-react'
import logo from '../../assets/logo.svg'
import { YandexIcon } from '../atoms/YandexIcon'
import { ListRow, TrackBadges } from '../molecules/ListRow'
import { jump, moveInQueue, toggle, usePlayer } from '../../api/player'
import { updateSettings, settings, type RadioSource } from '../../api/settings'
import { isYandexId } from '../../api/source'
import { yandexAccount } from '../../api/yandex'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import styles from './QueuePanel.module.css'

/** Откуда радио продолжает очередь: пока ничего не выбрано, горит источник последнего трека. Виден при входе в Яндекс */
function RadioSources() {
  const signedIn = yandexAccount.use(a => !!a.token)
  const chosen = settings.use(s => s.radioSources)
  const { queue } = usePlayer()
  if (!signedIn) return null
  const seed: RadioSource = isYandexId(queue[queue.length - 1]?.videoId) ? 'yandex' : 'youtube'
  const active = chosen.length ? chosen : [seed]
  const toggle = (s: RadioSource) => {
    const next = active.includes(s) ? active.filter(x => x !== s) : [...active, s]
    if (next.length) updateSettings({ radioSources: next })
  }
  const chip = (s: RadioSource, label: string, icon: React.ReactNode) => (
    <button className={active.includes(s) ? styles.chipOn : ''} aria-label={label} aria-pressed={active.includes(s)} onClick={() => toggle(s)}>{icon}</button>
  )
  return (
    <div className={styles.radio}>
      <span>{t('Radio from')}</span>
      <div className={styles.chips} role="group" aria-label={t('Radio from')}>
        {chip('youtube', 'YouTube Music', <img src={logo} alt="" />)}
        {chip('yandex', 'Yandex Music', <YandexIcon size={20} />)}
      </div>
    </div>
  )
}

interface Drag { from: number; startY: number; dy: number; rowH: number }

/** Очередь целиком: сыгранные приглушены над текущим, тап играет (по текущему ставит паузу), ручка справа
 *  перетаскивает (только ещё не сыгранные), долгий тап открывает меню. Сама прокручивается, плеер ставит её на текущий трек */
export const QueuePanel = memo(function QueuePanel() {
  const { queue, index } = usePlayer()
  const nav = useNav()
  const [drag, setDrag] = useState<Drag | null>(null)

  const target = drag ? Math.max(index, Math.min(queue.length - 1, drag.from + Math.round(drag.dy / drag.rowH))) : -1

  // соседи уступают место перетаскиваемой строке
  const shift = (i: number) => {
    if (!drag || i === drag.from) return 0
    if (drag.from < i && i <= target) return -drag.rowH
    if (target <= i && i < drag.from) return drag.rowH
    return 0
  }

  return (
    <div className={styles.list} data-queue>
      {queue.map((track, i) => (
        <div
          key={track.videoId + i}
          // якорь прокрутки очереди (NowPlaying.alignQueue): два сыгранных трека над текущим
          data-current={i === Math.max(0, index - 2) || undefined}
          className={`${styles.item} ${i < index ? styles.played : ''} ${drag?.from === i ? styles.dragging : ''} ${drag ? styles.animated : ''}`}
          style={drag ? { transform: `translateY(${drag.from === i ? drag.dy : shift(i)}px)` } : undefined}
        >
          <ListRow
            cover={track.thumbnail}
            title={track.title}
            subtitle={track.artist}
            active={i === index}
            now={i === index}
            eagerCover={Math.abs(i - index) <= 12}
            badge={<TrackBadges track={track} />}
            onClick={i === index ? toggle : () => jump(i)}
            onLongPress={() => nav.openTrackMenu(track, { queueIndex: i === index ? undefined : i })}
            trailing={i >= index && (
              <>
                <span
                  className={styles.handle}
                  aria-label={t('Reorder')}
                  onClick={e => e.stopPropagation()}
                  onTouchStart={e => {
                    const row = e.currentTarget.closest(`.${styles.item}`) as HTMLElement
                    navigator.vibrate?.(8)
                    setDrag({ from: i, startY: e.touches[0].clientY, dy: 0, rowH: row.offsetHeight })
                  }}
                  onTouchMove={e => {
                    const y = e.touches[0].clientY
                    setDrag(d => d && { ...d, dy: y - d.startY })
                  }}
                  onTouchEnd={() => {
                    if (drag) moveInQueue(drag.from, target)
                    setDrag(null)
                  }}
                  onTouchCancel={() => setDrag(null)}
                >
                  <Equal size={20} />
                </span>
              </>
            )}
          />
        </div>
      ))}
      <RadioSources />
    </div>
  )
})
