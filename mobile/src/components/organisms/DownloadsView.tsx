import { useMemo, useState } from 'react'
import { ArrowDownAZ, Calendar, Trash2 } from 'lucide-react'
import { PageHeader } from '../molecules/PageHeader'
import { ListRow } from '../molecules/ListRow'
import { EmptyState } from '../atoms/Status'
import { removeDownload, useDownloads } from '../../api/offline'
import { playList, usePlayer } from '../../api/player'
import { sortTracksByAlbum, type TrackSortMode } from '../../utils/sortTracks'
import { useNav } from '../../nav'
import { fmtSize } from '../../utils/format'
import { t } from '../../i18n'
import styles from './LibraryView.module.css'
import collectionStyles from './CollectionView.module.css'

/** Строки скачанных треков; limit: первые несколько (на главной без сети), там же без кнопки удаления */
export function DownloadedTracks({ limit, sortMode = 'default' }: { limit?: number; sortMode?: TrackSortMode }) {
  const nav = useNav()
  const { queue, index } = usePlayer()
  const downloads = useDownloads()
  const ordered = useMemo(() => {
    if (sortMode !== 'album') return downloads
    const byId = new Map(downloads.map(d => [d.track.videoId, d]))
    return sortTracksByAlbum(downloads.map(d => d.track))
      .map(track => byId.get(track.videoId))
      .filter((d): d is NonNullable<typeof d> => !!d)
  }, [downloads, sortMode])
  const tracks = ordered.map(d => d.track)
  return ordered.slice(0, limit).map(({ track, size }, i) => (
    <ListRow
      key={track.videoId}
      cover={track.thumbnail}
      title={track.title}
      subtitle={`${track.artist} • ${fmtSize(size)}`}
      active={queue[index]?.videoId === track.videoId}
      onClick={() => playList(tracks, i)}
      onLongPress={() => nav.openTrackMenu(track)}
      trailing={!limit && (
        <button className={styles.rowButton} aria-label={t('Delete download')} onClick={e => { e.stopPropagation(); removeDownload(track.videoId) }}>
          <Trash2 size={20} />
        </button>
      )}
    />
  ))
}

export function DownloadsView() {
  const downloads = useDownloads()
  const [sortMode, setSortMode] = useState<TrackSortMode>('default')
  const total = downloads.reduce((sum, d) => sum + d.size, 0)
  return (
    <>
      <PageHeader back title={t('Downloads')} />
      {downloads.length === 0 && <EmptyState>{t('Downloaded tracks play without internet. Save one from the player.')}</EmptyState>}
      {downloads.length > 0 && <p className={styles.summary}>{t('{n} tracks', { n: downloads.length })}, {fmtSize(total)}</p>}
      {downloads.length > 1 && (
        <div className={collectionStyles.sortRow}>
          <div className={collectionStyles.sortChips} role="group" aria-label={t('Sort')}>
            <button
              className={`${collectionStyles.sortChip} ${sortMode === 'default' ? collectionStyles.sortChipActive : ''}`}
              aria-pressed={sortMode === 'default'}
              onClick={() => setSortMode('default')}
            >
              <Calendar size={15} />
              {t('By date')}
            </button>
            <button
              className={`${collectionStyles.sortChip} ${sortMode === 'album' ? collectionStyles.sortChipActive : ''}`}
              aria-pressed={sortMode === 'album'}
              onClick={() => setSortMode('album')}
            >
              <ArrowDownAZ size={15} />
              {t('By album')}
            </button>
          </div>
        </div>
      )}
      <DownloadedTracks sortMode={sortMode} />
    </>
  )
}
