import { useEffect, useState } from 'react'
import { Heart, Pin } from 'lucide-react'
import { onPinChange, setPinned } from '../../api/music'
import { setLike } from '../../api/source'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import type { Collection, MediaItem } from '../../types'
import styles from './HeaderToggles.module.css'

interface ToggleProps {
  on: boolean
  label: (on: boolean) => string
  icon: (on: boolean) => React.ReactNode
  onClass: string
  /** ошибка возвращает кнопку в прежнее состояние */
  onToggle: (on: boolean) => Promise<unknown> | void
}

function Toggle({ on: initial, label, icon, onClass, onToggle }: ToggleProps) {
  const nav = useNav()
  const [on, setOn] = useState(initial)
  useEffect(() => setOn(initial), [initial])
  const click = async () => {
    setOn(!on)
    navigator.vibrate?.(10)
    try {
      await onToggle(!on)
    } catch {
      setOn(on)
      nav.toast(t('Something went wrong, try again'))
    }
  }
  return (
    <button className={`${styles.toggle} ${on ? onClass : ''}`} aria-label={label(on)} aria-pressed={on} onClick={click}>
      {icon(on)}
    </button>
  )
}

/** Единственный сердечко проекта: и кнопка лайка, и индикатор в строке трека */
export function HeartGlyph({ on, size = 22 }: { on: boolean; size?: number }) {
  return <Heart key={String(on)} size={size} fill={on ? 'currentColor' : 'none'} className={on ? styles.pop : ''} />
}

const heart = (on: boolean) => <HeartGlyph on={on} />

/** Лайк песни */
export function LikeToggle({ liked, onToggle }: { liked: boolean; onToggle: (liked: boolean) => Promise<unknown> | void }) {
  return <Toggle on={liked} label={on => (on ? t('Unlike') : t('Like'))} icon={heart} onClass={styles.liked} onToggle={onToggle} />
}

/** «Save to library» для альбома/плейлиста: тот же лайк, но по playlistId */
export function SaveToggle({ library }: { library: NonNullable<Collection['library']> }) {
  const nav = useNav()
  return (
    <Toggle
      on={library.saved}
      label={on => (on ? t('Remove from library') : t('Save to library'))}
      icon={heart}
      onClass={styles.liked}
      onToggle={async v => {
        await setLike({ playlistId: library.playlistId }, v)
        // объект лежит в кэше страниц: следующее открытие покажет новое состояние
        library.saved = v
        nav.toast(v ? t('Saved to library') : t('Removed from library'))
      }}
    />
  )
}

/** Закрепление в «Listen again»; кнопки нет, если YouTube не дал токенов */
export function PinToggle({ id, target }: { id: string; target: Pick<MediaItem, 'pin' | 'pinned'> }) {
  const nav = useNav()
  const [pinned, setPinnedState] = useState(!!target.pinned)
  // одна и та же вещь может быть открыта в меню и на странице одновременно
  useEffect(() => onPinChange((changed, v) => { if (changed === id) setPinnedState(v) }), [id])
  if (!target.pin) return null
  return (
    <Toggle
      on={pinned}
      label={on => (on ? t('Unpin from Listen again') : t('Pin to Listen again'))}
      icon={on => <Pin size={21} fill={on ? 'currentColor' : 'none'} />}
      onClass={styles.pinned}
      onToggle={async v => {
        await setPinned(id, target.pin!, v)
        target.pinned = v || undefined
        nav.toast(v ? t('Pinned to Listen again') : t('Unpinned from Listen again'))
      }}
    />
  )
}
