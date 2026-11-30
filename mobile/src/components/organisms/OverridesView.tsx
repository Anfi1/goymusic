import { X } from 'lucide-react'
import { PageHeader } from '../molecules/PageHeader'
import { ListRow } from '../molecules/ListRow'
import { EmptyState } from '../atoms/Status'
import { removeOverride, useOverrides } from '../../api/overrides'
import { playList } from '../../api/player'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import styles from './LibraryView.module.css'

export function OverridesView() {
  const nav = useNav()
  const overrides = useOverrides()
  const tracks = overrides.map(o => o.original)
  return (
    <>
      <PageHeader back title={t('Overridden')} />
      {overrides.length === 0 && <EmptyState>{t('Tracks with an overridden audio source show up here. Pick one with Override in the player.')}</EmptyState>}
      {overrides.map(({ original, alt }, i) => (
        <ListRow
          key={original.videoId}
          cover={original.thumbnail}
          title={original.title}
          subtitle={t('Plays: {title}, {artist}', { title: alt.title, artist: alt.artist })}
          onClick={() => playList(tracks, i)}
          onLongPress={() => nav.openTrackMenu(original)}
          trailing={
            <button className={styles.rowButton} aria-label={t('Remove override')} onClick={e => { e.stopPropagation(); removeOverride(original.videoId) }}>
              <X size={20} />
            </button>
          }
        />
      ))}
    </>
  )
}
