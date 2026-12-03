import { useEffect, useReducer } from 'react'
import { ChevronRight, Shuffle } from 'lucide-react'
import { PageHeader } from '../molecules/PageHeader'
import { MediaCard, Shelf } from '../molecules/Shelf'
import { TrackRow } from '../molecules/ListRow'
import { EmptyState, ErrorState, Spinner } from '../atoms/Status'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { CollectionView } from './CollectionView'
import { ArtistView } from './ArtistView'
import { useLoad } from '../../hooks/useLoad'
import { onPinChange } from '../../api/music'
import { getBrowse, type Mood, type Section } from '../../api/source'
import { playCollection } from '../../api/player'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import type { BrowseRef, MediaItem } from '../../types'
import styles from './BrowseView.module.css'
import col from './CollectionView.module.css'

const LAYOUT = { grid: styles.moodGrid, scroll: styles.moodScroller, chips: styles.chips }

/** Кнопки-ссылки на подборки: настроения и жанры, разделы Explore */
export function MoodButtons({ moods, layout }: { moods: Mood[]; layout: keyof typeof LAYOUT }) {
  const nav = useNav()
  return (
    <div className={LAYOUT[layout]}>
      {moods.map(m => (
        <button key={m.ref.browseId + m.ref.params} className={styles.mood} onClick={() => nav.push({ type: 'browse', ...m.ref })}>
          {t(m.title)}
        </button>
      ))}
    </div>
  )
}

function Heading({ section }: { section: Section }) {
  const nav = useNav()
  const more = section.more
  if (!section.title) return null
  if (!more) return <h2 className={styles.heading}>{t(section.title)}</h2>
  return (
    <button className={styles.heading} onClick={() => nav.push({ type: 'browse', ...more })}>
      {t(section.title)}<ChevronRight size={22} />
    </button>
  )
}

/** Секции Explore и страниц-подборок: полки, сетки и кнопки настроений */
export function Sections({ sections }: { sections: Section[] }) {
  const [, bump] = useReducer((n: number) => n + 1, 0)
  useEffect(() => onPinChange((id, pinned) => {
    let changed = false
    for (const s of sections) {
      if (!s.wrap || s.moods) continue
      for (const item of s.items) {
        if (item.id === id) {
          item.pinned = pinned || undefined
          changed = true
        }
      }
    }
    if (changed) bump()
  }), [sections])

  return <>{sections.map((s, i) => {
    if (!s.moods && !s.wrap) return <Shelf key={i} shelf={s} />
    return (
      <section key={i} className={styles.section}>
        <Heading section={s} />
        {s.moods
          ? <MoodButtons moods={s.moods} layout={s.wrap ? 'grid' : 'scroll'} />
          : <div className={styles.grid}>{s.items.map(item => <MediaCard key={item.kind + item.id} item={item} />)}</div>}
      </section>
    )
  })}</>
}

export function BrowseView(ref: BrowseRef) {
  // «More» у полок иногда ведёт на обычный плейлист или артиста: у них свои страницы
  if (/^(VL|PL|RD|OLAK)/.test(ref.browseId)) return <CollectionView id={ref.browseId} kind="playlist" />
  if (ref.browseId.startsWith('MPRE')) return <CollectionView id={ref.browseId} kind="album" />
  // UC с params: раздел артиста («Playlists by», «Live performances»), а не его страница
  if (ref.browseId.startsWith('UC') && !ref.params) return <ArtistView id={ref.browseId} />
  return <BrowsePage {...ref} />
}

function BrowsePage(ref: BrowseRef) {
  const page = useLoad(`browse:${ref.browseId}:${ref.params ?? ''}`, () => getBrowse(ref))
  // страница из одного списка треков (песни артиста в библиотеке, живые выступления) идёт строками сверху вниз
  const list = page.data?.length === 1 && page.data[0].layout === 'rows' ? page.data[0].items : null
  return (
    <>
      <PageHeader back title={t(ref.title)} />
      {page.loading && <Spinner />}
      {page.error && <ErrorState message={page.error} onRetry={page.reload} />}
      {page.data?.length === 0 && <EmptyState>{t('Nothing here yet')}</EmptyState>}
      {list ? <TrackList id={ref.browseId} items={list} /> : page.data && <Sections sections={page.data} />}
    </>
  )
}

function TrackList({ id, items }: { id: string; items: MediaItem[] }) {
  const tracks = items.map(i => i.track!)
  const play = (shuffle: boolean, start = 0) => playCollection(id, { items: tracks }, shuffle, start)
  return <>
    <div className={styles.listActions}>
      <button className={col.secondary} onClick={() => play(true)}><Shuffle size={18} /> {t('Shuffle')}</button>
      <button className={col.primary} onClick={() => play(false)}><StrictPlayIcon playing={false} size={18} /> {t('Play')}</button>
    </div>
    {items.map((item, i) => <TrackRow key={item.id + i} track={item.track!} item={item} onClick={() => play(false, i)} />)}
  </>
}
