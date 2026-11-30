import { Trash2 } from 'lucide-react'
import { PageHeader } from '../molecules/PageHeader'
import { ListRow } from '../molecules/ListRow'
import { EmptyState } from '../atoms/Status'
import { removeDownload, useDownloads } from '../../api/offline'
import { playList, usePlayer } from '../../api/player'
import { useNav } from '../../nav'
import { fmtSize } from '../../utils/format'
import { t } from '../../i18n'
import styles from './LibraryView.module.css'

/** Строки скачанных треков; limit: первые несколько (на главной без сети), там же без кнопки удаления */
export function DownloadedTracks({ limit }: { limit?: number }) {
  const nav = useNav()
  const { queue, index } = usePlayer()
  const downloads = useDownloads()
  const tracks = downloads.map(d => d.track)
  return downloads.slice(0, limit).map(({ track, size }, i) => (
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
  const total = downloads.reduce((sum, d) => sum + d.size, 0)
  return (
    <>
      <PageHeader back title={t('Downloads')} />
      {downloads.length === 0 && <EmptyState>{t('Downloaded tracks play without internet. Save one from the player.')}</EmptyState>}
      {downloads.length > 0 && <p className={styles.summary}>{t('{n} tracks', { n: downloads.length })}, {fmtSize(total)}</p>}
      <DownloadedTracks />
    </>
  )
}
