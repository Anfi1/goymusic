import { useEffect, useRef } from 'react'
import { Music } from 'lucide-react'
import { Spinner, EmptyState } from '../atoms/Status'
import { useLoad } from '../../hooks/useLoad'
import { getLyrics } from '../../api/lyrics'
import { seek, useProgress } from '../../api/player'
import type { Track } from '../../types'
import { centerIn } from '../../utils/scroll'
import { t } from '../../i18n'
import styles from './NowPlaying.module.css'

export function LyricsPanel({ track }: { track: Track }) {
  const lyrics = useLoad(`lyrics:${track.videoId}`, () => getLyrics(track))
  const { time } = useProgress()
  const ref = useRef<HTMLDivElement>(null)
  const l = lyrics.data

  const active = l?.kind === 'synced' ? l.lines.findLastIndex(line => line.time <= time + 0.2) : -1

  useEffect(() => {
    centerIn(ref.current, ref.current?.querySelector(`[data-line="${active}"]`), true)
  }, [active])

  if (lyrics.loading) return <div className={styles.panel}><Spinner /></div>
  if (!l || l.kind === 'none') return <div className={styles.panel}><EmptyState>{t('No lyrics found')}</EmptyState></div>
  if (l.kind === 'instrumental') {
    return (
      <div className={`${styles.panel} ${styles.instrumental}`}>
        <Music size={40} />
        <span>{t('Instrumental')}</span>
      </div>
    )
  }
  return (
    <div ref={ref} className={`${styles.panel} ${styles.lyrics}`} data-scroll>
      {l.kind === 'synced'
        ? l.lines.map((line, i) => (
          <p
            key={i}
            data-line={i}
            className={`${styles.line} ${i === active ? styles.lineActive : ''} ${i < active ? styles.linePast : ''}`}
            onClick={() => seek(line.time)}
          >
            {line.text || '♪'}
          </p>
        ))
        : <p className={styles.plain}>{l.text}</p>}
      <p className={styles.source}>{t('Source: {source}', { source: l.source })}</p>
    </div>
  )
}
