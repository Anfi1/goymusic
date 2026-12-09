import { memo, useCallback, useMemo } from 'react'
import { MoreVertical, Zap } from 'lucide-react'
import { Cover } from '../atoms/Cover'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { useNav, useOpenItem } from '../../nav'
import { longPress, warmCover } from '../../hooks/gestures'
import { toggle, usePlayerSelector, useProgress } from '../../api/player'
import { isYandexId, useMode, useTrackLiked } from '../../api/source'
import { YandexIcon } from '../atoms/YandexIcon'
import { parsePlays } from '../../utils/popular'
import { HeartGlyph } from './HeaderToggles'
import type { MediaItem, Track } from '../../types'
import { t } from '../../i18n'
import styles from './ListRow.module.css'

interface Props {
  /** URL обложки или иконка */
  cover: string | React.ReactNode
  title: string
  subtitle: string
  round?: boolean
  active?: boolean
  onClick: () => void
  onLongPress?: () => void
  trailing?: React.ReactNode
  /** значок в начале второй строки, перед подписью */
  badge?: React.ReactNode
  /** строка играющего трека: фон заполняется прогрессом, на обложке эквалайзер */
  now?: boolean
  /** приглушить строку, как YouTube делает с недоступными в регионе треками; тап при этом работает */
  dim?: boolean
  /** загружать обложку сразу без fadeIn (например, видимое окно очереди) */
  eagerCover?: boolean
}

export const ListRow = memo(function ListRow({ cover, title, subtitle, round, active, onClick, onLongPress, trailing, badge, now, dim, eagerCover }: Props) {
  const coverUrl = typeof cover === 'string' ? cover : undefined
  const lp = useMemo(() => (onLongPress ? longPress(onLongPress, coverUrl) : undefined), [onLongPress, coverUrl])
  return (
    <div className={`${styles.row} ${active ? styles.active : ''} ${dim ? styles.dim : ''}`} onClick={onClick} {...lp}>
      {now && <ProgressFill />}
      {typeof cover === 'string'
        ? <div className={styles.coverBox}><Cover src={cover} size={48} round={round} eager={eagerCover} noFade />{now && <NowBars />}</div>
        : <div className={styles.iconBox}>{cover}</div>}
      <div className={styles.text}>
        <div className={styles.title}>{title}</div>
        {(subtitle || badge) && <div className={styles.subtitle}>{badge}{subtitle}</div>}
      </div>
      {trailing}
    </div>
  )
})

// отдельные компоненты: timeupdate перерисовывает только играющую строку, а не весь список
export function ProgressFill() {
  const { time, duration } = useProgress()
  return <div className={styles.fill} style={{ transform: `scaleX(${duration ? Math.min(1, time / duration) : 0})` }} />
}

/** На обложке играющей строки: эквалайзер, пока играет, и значок play на паузе */
export function NowBars({ className = '' }: { className?: string }) {
  const playing = usePlayerSelector(s => s.playing)
  return (
    <div className={`${styles.bars} ${className}`} aria-label={t(playing ? 'Playing' : 'Paused')}>
      {playing ? <><span /><span /><span /></> : <StrictPlayIcon playing={false} size={20} className={styles.pausedIcon} />}
    </div>
  )
}

const MoreButton = memo(function MoreButton({ track, item }: { track: Track; item?: MediaItem }) {
  const nav = useNav()
  return (
    <button className={styles.more} aria-label={t('More')} onPointerDown={() => warmCover(track.thumbnail)} onClick={e => {
      e.stopPropagation()
      nav.openTrackMenu(track, { item })
    }}>
      <MoreVertical size={20} />
    </button>
  )
})

/** Лайк трека: у играющего состояние знает плеер, у остальных - точечная подписка boolean без перерисовки соседей */
function useLiked(track: Track): boolean {
  const playerLiked = usePlayerSelector(s => (s.queue[s.index]?.videoId === track.videoId ? s.liked : undefined))
  const storeLiked = useTrackLiked(track)
  return playerLiked != null ? playerLiked : storeLiked
}

const POPULARITY_LABEL = { popular: 'Popular', hot: 'Hit', top: 'Top hit' } as const

/** Значки перед подписью: лайк (только показывает, ставится из меню) и молния популярности в альбоме */
export const TrackBadges = memo(function TrackBadges({ track }: { track: Track }) {
  const on = useLiked(track)
  // трек Яндекса среди YouTube (очередь, история): отличаем значком; в режиме Яндекса он везде свой
  const foreign = useMode() === 'youtube' && isYandexId(track.videoId)
  const p = track.popularity
  if (!on && !p && !foreign) return null
  return (
    <>
      {foreign && <YandexIcon size={13} className={styles.source} />}
      {on && <span className={styles.liked} aria-label={t('Liked')}><HeartGlyph on size={12} /></span>}
      {p && (
        <span className={`${styles.zap} ${styles[p]}`} aria-label={t(POPULARITY_LABEL[p])}>
          <Zap size={12} fill={p === 'popular' ? 'none' : 'currentColor'} />
        </span>
      )}
    </>
  )
})

// «1.2M plays» → «1.2M прослушиваний»: число остаётся сжатым от YouTube, склоняется по полному значению
const playsText = (raw: string) => /plays?$/.test(raw)
  ? t('{count} plays', { n: parsePlays(raw) ?? 0, count: raw.replace(/\s*plays?$/, '') })
  : raw

/** item: элемент ленты, если строка из него, чтобы меню знало лайк и закрепление;
 *  showPlays: страницы коллекций показывают число прослушиваний из самой строки */
export const TrackRow = memo(function TrackRow({
  track,
  item,
  showPlays,
  onClick,
  index,
  onPlayIndex,
}: {
  track: Track
  item?: MediaItem
  showPlays?: boolean
  onClick?: () => void
  index?: number
  onPlayIndex?: (index: number) => void
}) {
  const now = usePlayerSelector(s => s.queue[s.index]?.videoId === track.videoId)
  const nav = useNav()
  const count = item?.views ?? (showPlays ? track.plays : undefined)
  const handleClick = useCallback(() => {
    if (now) {
      toggle()
      return
    }
    if (onPlayIndex && index !== undefined) onPlayIndex(index)
    else onClick?.()
  }, [now, onPlayIndex, index, onClick])
  const handleLongPress = useCallback(() => {
    nav.openTrackMenu(track, { item })
  }, [nav, track, item])
  const badge = useMemo(() => <TrackBadges track={track} />, [track])
  const trailing = useMemo(() => <MoreButton track={track} item={item} />, [track, item])
  return (
    <ListRow
      cover={track.thumbnail}
      title={track.title}
      subtitle={count ? `${track.artist} • ${playsText(count)}` : track.artist}
      active={now}
      now={now}
      dim={track.greyed}
      // повторный тап по играющему треку ставит паузу, а не перезапускает его
      onClick={handleClick}
      onLongPress={handleLongPress}
      badge={badge}
      trailing={trailing}
    />
  )
})

export const MediaRow = memo(function MediaRow({ item }: { item: MediaItem }) {
  const open = useOpenItem()
  const nav = useNav()
  const onOpen = useCallback(() => open(item), [open, item])
  const onLongPress = useCallback(() => nav.openMediaMenu(item), [nav, item])
  if (item.track) return <TrackRow track={item.track} item={item} onClick={onOpen} />
  return (
    <ListRow
      cover={item.thumbnail}
      title={item.title}
      subtitle={item.subtitle}
      round={item.kind === 'artist'}
      onClick={onOpen}
      onLongPress={onLongPress}
    />
  )
})
