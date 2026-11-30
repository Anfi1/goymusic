import { useState } from 'react'
import { Download, Eye, MoreVertical, Shuffle, X } from 'lucide-react'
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
import { useNav, useOpenArtist } from '../../nav'
import { t } from '../../i18n'
import styles from './CollectionView.module.css'

export function CollectionView({ id, kind }: { id: string; kind: 'album' | 'playlist' }) {
  const col = useLoad(`collection:${id}`, () => getCollection(id, kind))
  const { items, next, hasMore, busy, failed, loadMore } = usePages(col.data?.tracks)
  const c = col.data
  const nav = useNav()
  const open = useOpenArtist()
  const batch = useBatch()
  const [menu, setMenu] = useState(false)
  const mine = !!batch && !batch.finished && batch.title === c?.title

  const play = (shuffle: boolean, start = 0) => playCollection(id, { items, next }, shuffle, start)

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
      {items.map((t, i) => <TrackRow key={t.videoId + i} track={t} showPlays onClick={() => play(false, i)} />)}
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
