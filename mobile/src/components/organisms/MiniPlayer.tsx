import { SkipBack, SkipForward } from 'lucide-react'
import { Cover } from '../atoms/Cover'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { SleepBadge } from '../atoms/SleepBadge'
import { next, prev, toggle, usePlayer, useProgress } from '../../api/player'
import { useVerticalDrag } from '../../hooks/gestures'
import { animateMorph, dragMorph } from './NowPlaying'
import { t } from '../../i18n'
import styles from './MiniPlayer.module.css'

function MiniProgress() {
  const { time, duration } = useProgress()
  return (
    <div
      className={styles.progress}
      style={{ transform: `scaleX(${duration ? Math.min(1, time / duration) : 0})` }}
    />
  )
}

export function MiniPlayer({ onOpen }: { onOpen: () => void }) {
  const { queue, index, playing, loading, error, fromElsewhere } = usePlayer()
  // свайп вверх разворачивает мини-плеер в большой тем же морфом, что и тап, только за пальцем;
  // отпустили: доезжает до плеера или обратно в мини-плеер
  const drag = useVerticalDrag({
    onMove: dy => dragMorph(Math.min(0, dy)),
    onEnd: (dy, v) => {
      const open = v < -0.3 || (dy < -100 && v < 0.3)
      animateMorph(open ? 0 : 1)
      if (open) onOpen()
    },
    onCancel: () => animateMorph(1),
    owns: () => true,
  })
  const track = queue[index]
  if (!track) return null
  return (
    <div
      className={`${styles.mini} ${loading ? styles.loading : ''}`}
      data-mini="box"
      onClick={onOpen}
      {...drag}
    >
      <MiniProgress />
      <div data-mini="cover"><Cover key={track.videoId} src={track.thumbnail} size={44} className={styles.cover} /></div>
      <div className={styles.text} data-mini="text">
        <div className={styles.title}>{track.title}</div>
        <div className={`${styles.artist} ${error ? styles.error : ''}`}>
          {error ?? <><SleepBadge className={styles.sleep} iconSize={11} />{fromElsewhere ? t('From another app') : track.artist}</>}
        </div>
      </div>
      <button className={styles.btn} aria-label={t('Previous')} onClick={e => { e.stopPropagation(); prev() }}>
        <SkipBack size={22} fill="currentColor" />
      </button>
      <button className={`${styles.btn} ${styles.playBtn}`} data-mini="controls" aria-label={playing ? t('Pause') : t('Play')} onClick={e => { e.stopPropagation(); toggle() }}>
        <StrictPlayIcon playing={playing} loading={loading} size={24} />
      </button>
      <button className={styles.btn} aria-label={t('Next')} onClick={e => { e.stopPropagation(); next() }}>
        <SkipForward size={22} fill="currentColor" />
      </button>
    </div>
  )
}
