import { Loader2, Pause, Play } from 'lucide-react'
import styles from './PlayPauseIcon.module.css'

/** Play/pause кнопки плеера: пока грузится поток, иконка перетекает в спиннер внутри той же кнопки.
 *  Намеренно оставлен на lucide и только для большого плеера (NowPlaying без compact): это единственная
 *  кнопка, которой пользователь смотрит чаще всего, и у неё своя анимация смены состояния.
 *  Не «приводить к общему виду» вместе с остальными: строгий глиф вне большого плеера — StrictPlayIcon */
export function PlayPauseIcon({ playing, loading, size }: { playing: boolean; loading: boolean; size: number }) {
  const shown = loading ? 'load' : playing ? 'pause' : 'play'
  const cls = (s: string) => `${styles.icon} ${shown === s ? styles.on : ''}`
  return (
    <span className={styles.box} style={{ width: size, height: size }}>
      <span className={`${cls('play')} ${styles.play}`}><Play size={size} fill="currentColor" /></span>
      <span className={cls('pause')}><Pause size={size} fill="currentColor" /></span>
      <span className={cls('load')}><Loader2 size={size} className={styles.spin} /></span>
    </span>
  )
}
