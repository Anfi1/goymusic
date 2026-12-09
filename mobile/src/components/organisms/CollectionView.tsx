import { useEffect, useMemo, useState } from 'react'
import { ArrowDownAZ, Calendar, Download, Eye, ListOrdered, MoreVertical, Shuffle, X } from 'lucide-react'
import { HeaderButton, PageHeader } from '../molecules/PageHeader'
import { PinToggle, SaveToggle } from '../molecules/HeaderToggles'
import { BottomSheet, SheetAction } from '../molecules/BottomSheet'
import { TrackRow } from '../molecules/ListRow'
import { Cover } from '../atoms/Cover'
import { ErrorState, LoadMore, Spinner } from '../atoms/Status'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { useLoad, usePages } from '../../hooks/useLoad'
import { getCollection } from '../../api/source'
import { playCollection } from '../../api/player'
import { cancelBatch, collapseBatch, downloadBatch, useBatch } from '../../api/offline'
import { settings, updateSettings } from '../../api/settings'
import { isLikedCollectionId, sortTracksByAlbum, type TrackSortMode } from '../../utils/sortTracks'
import { useNav, useOpenArtist } from '../../nav'
import { t } from '../../i18n'
import styles from './CollectionView.module.css'

export function CollectionView({ id, kind }: { id: string; kind: 'album' | 'playlist' }) {
  const isLiked = kind === 'playlist' && isLikedCollectionId(id)
  const likedSort = settings.use(s => s.likedSort)
  const [localSort, setLocalSort] = useState<TrackSortMode>('default')
  useEffect(() => { setLocalSort('default') }, [id])

  const sortMode: TrackSortMode = kind === 'playlist' ? (isLiked ? likedSort : localSort) : 'default'
  const setSortMode = (mode: TrackSortMode) => {
    if (isLiked) updateSettings({ likedSort: mode })
    else setLocalSort(mode)
  }

  const col = useLoad(`collection:${id}`, () => getCollection(id, kind))
  const { items, next, hasMore, busy, failed, loadingAll, loadMore } = usePages(col.data?.tracks, {
    loadAll: sortMode === 'album',
  })
  const displayItems = useMemo(
    () => (sortMode === 'album' ? sortTracksByAlbum(items) : items),
    [items, sortMode],
  )
  const c = col.data
  const nav = useNav()
  const open = useOpenArtist()
  const batch = useBatch()
  const [menu, setMenu] = useState(false)
  const mine = !!batch && !batch.finished && batch.title === c?.title

  const play = (shuffle: boolean, start = 0) =>
    playCollection(
      id,
      { items: displayItems, next: sortMode === 'album' && !shuffle ? undefined : next },
      shuffle,
      start,
    )

  return (
    <>
      <PageHeader back actions={c && <>
        {c.library && <SaveToggle library={c.library} />}
        <PinToggle id={id} target={c} />
        <HeaderButton label={t('More')} onClick={() => setMenu(true)}><MoreVertical size={22} /></HeaderButton>
      </>} />
      {col.loading && <Spinner />}
      {col.error && <ErrorState message={col.error} onRetry={col.reload} />}
      {c && (
        <div className={styles.hero}>
          <Cover src={c.thumbnail} className={styles.cover} />
          <h2 className={styles.title}>{t(c.title)}</h2>
          {c.artists?.length
            ? <div className={styles.subtitle}>{c.artists.map((a, i) => <span key={a.id}>{i > 0 && ', '}<button className={styles.artist} onClick={() => open(a)}>{a.name}</button></span>)}</div>
            : c.subtitle && <div className={styles.subtitle}>{c.subtitle}</div>}
          {c.meta && <div className={styles.meta}>{c.meta}</div>}
          <div className={styles.actions}>
            <button className={styles.secondary} onClick={() => play(true)}><Shuffle size={18} /> {t('Shuffle')}</button>
            <button className={styles.primary} onClick={() => play(false)}><StrictPlayIcon playing={false} size={18} /> {t('Play')}</button>
          </div>
        </div>
      )}
      {c && kind === 'playlist' && items.length > 1 && (
        <div className={styles.sortRow}>
          <div className={styles.sortChips} role="group" aria-label={t('Sort')}>
            <button
              className={`${styles.sortChip} ${sortMode === 'default' ? styles.sortChipActive : ''}`}
              aria-pressed={sortMode === 'default'}
              onClick={() => setSortMode('default')}
            >
              {isLiked ? <Calendar size={15} /> : <ListOrdered size={15} />}
              {t(isLiked ? 'By date' : 'Default order')}
            </button>
            <button
              className={`${styles.sortChip} ${sortMode === 'album' ? styles.sortChipActive : ''}`}
              aria-pressed={sortMode === 'album'}
              onClick={() => setSortMode('album')}
            >
              <ArrowDownAZ size={15} />
              {t('By album')}
            </button>
          </div>
          {loadingAll && (
            <span className={styles.sortStatus}>{t('Loading all tracks ({n})...', { n: items.length })}</span>
          )}
        </div>
      )}
      {displayItems.map((track, i) => <TrackRow key={track.videoId + i} track={track} showPlays onClick={() => play(false, i)} />)}
      {hasMore && <LoadMore onVisible={loadMore} busy={busy} failed={failed} />}
      {menu && c && (
        <BottomSheet onClose={() => setMenu(false)}>
          {mine
            ? <>
              {batch.collapsed && <SheetAction icon={<Eye size={22} />} label={t('Show progress')} onClick={() => { setMenu(false); collapseBatch(false) }} />}
              <SheetAction icon={<X size={22} />} label={t('Cancel download')} onClick={() => { setMenu(false); cancelBatch() }} />
            </>
            : <SheetAction
              icon={<Download size={22} />}
              label={t(kind === 'album' ? 'Download album' : 'Download playlist')}
              onClick={() => { setMenu(false); nav.toast(t('Download started')); downloadBatch(c.title, { items, next }) }}
            />}
        </BottomSheet>
      )}
    </>
  )
}
