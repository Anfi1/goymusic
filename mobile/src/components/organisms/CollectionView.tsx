import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { ArrowDown, ArrowDownAZ, ArrowUp, ArrowUpZA, Calendar, Download, Eye, ListOrdered, MoreVertical, Shuffle, X } from 'lucide-react'
import { HeaderButton, PageHeader } from '../molecules/PageHeader'
import { PinToggle, SaveToggle } from '../molecules/HeaderToggles'
import { BottomSheet, SheetAction } from '../molecules/BottomSheet'
import { TrackRow } from '../molecules/ListRow'
import { VirtualTrackList } from '../molecules/VirtualTrackList'
import { Cover } from '../atoms/Cover'
import { ErrorState, LoadMore, Spinner } from '../atoms/Status'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { useLoad, usePages } from '../../hooks/useLoad'
import { usePageHidden } from '../../hooks/pageVisibility'
import { getCollection } from '../../api/source'
import { playCollection } from '../../api/player'
import { cancelBatch, collapseBatch, downloadBatch, useBatch } from '../../api/offline'
import { settings, updateSettings } from '../../api/settings'
import { isAlbumSortMode, isLikedCollectionId, normalizeTrackSortMode, sortTracks, type TrackSortMode } from '../../utils/sortTracks'
import { buildStableTrackKeys } from '../../utils/virtualList'
import { useNav, useOpenArtist } from '../../nav'
import { t } from '../../i18n'
import type { Track } from '../../types'
import styles from './CollectionView.module.css'

export const CollectionView = memo(function CollectionView({ id, kind }: { id: string; kind: 'album' | 'playlist' }) {
  const hidden = usePageHidden()
  const isLiked = kind === 'playlist' && isLikedCollectionId(id)
  const likedSort = normalizeTrackSortMode(settings.use(s => s.likedSort))
  const [localSort, setLocalSort] = useState<TrackSortMode>('default')
  useEffect(() => { setLocalSort('default') }, [id])

  const sortMode: TrackSortMode = kind === 'playlist' ? (isLiked ? likedSort : localSort) : 'default'
  const setSortMode = (mode: TrackSortMode) => {
    if (isLiked) updateSettings({ likedSort: mode })
    else setLocalSort(mode)
  }
  const onDateChip = () => setSortMode(sortMode === 'default' ? 'date-asc' : 'default')
  const onAlbumChip = () => setSortMode(sortMode === 'album-asc' ? 'album-desc' : 'album-asc')

  const colKey = `collection:${id}`
  const col = useLoad(colKey, () => getCollection(id, kind))
  const { items, next, hasMore, busy, failed, loadingAll, loadMore } = usePages(col.data?.tracks, {
    cacheKey: colKey,
    loadAll: sortMode !== 'default',
    maxPages: isLiked ? 100 : 50,
    paused: hidden,
  })
  const displayItems = useMemo(
    () => sortTracks(items, sortMode, { reverseWithinAlbum: isLiked }),
    [items, sortMode, isLiked],
  )
  const trackKeys = useMemo(() => buildStableTrackKeys(displayItems), [displayItems])
  const c = col.data
  const nav = useNav()
  const open = useOpenArtist()
  const batch = useBatch()
  const [menu, setMenu] = useState(false)
  const mine = !!batch && !batch.finished && batch.title === c?.title

  // Ссылка на актуальный список для стабильного onPlayIndex: строки не перерисовываются при подгрузке страниц
  const playContextRef = useRef({ id, displayItems, next, sortMode })
  playContextRef.current = { id, displayItems, next, sortMode }

  const play = useCallback((shuffle: boolean, start = 0) => {
    const ctx = playContextRef.current
    playCollection(
      ctx.id,
      { items: ctx.displayItems, next: ctx.sortMode !== 'default' && !shuffle ? undefined : ctx.next },
      shuffle,
      start,
    )
  }, [])

  const playAt = useCallback((index: number) => {
    play(false, index)
  }, [play])

  const renderTrack = useCallback(
    (track: Track, i: number) => (
      <TrackRow key={trackKeys[i]} track={track} index={i} showPlays onPlayIndex={playAt} />
    ),
    [trackKeys, playAt],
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
              className={`${styles.sortChip} ${!isAlbumSortMode(sortMode) ? styles.sortChipActive : ''}`}
              aria-pressed={!isAlbumSortMode(sortMode)}
              onClick={onDateChip}
            >
              {isLiked ? <Calendar size={15} /> : <ListOrdered size={15} />}
              {t(isLiked ? 'By date' : 'Default order')}
              {!isAlbumSortMode(sortMode) && (sortMode === 'date-asc' ? <ArrowUp size={14} /> : <ArrowDown size={14} />)}
            </button>
            <button
              className={`${styles.sortChip} ${isAlbumSortMode(sortMode) ? styles.sortChipActive : ''}`}
              aria-pressed={isAlbumSortMode(sortMode)}
              onClick={onAlbumChip}
            >
              {sortMode === 'album-desc' ? <ArrowUpZA size={15} /> : <ArrowDownAZ size={15} />}
              {t('By album')}
              {isAlbumSortMode(sortMode) && (sortMode === 'album-desc' ? <ArrowUp size={14} /> : <ArrowDown size={14} />)}
            </button>
          </div>
          {loadingAll && (
            <span className={styles.sortStatus}>{t('Loading all tracks ({n})...', { n: items.length })}</span>
          )}
        </div>
      )}
      <VirtualTrackList items={displayItems} renderItem={renderTrack} />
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
})
