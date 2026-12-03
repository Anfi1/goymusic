import { useEffect, useReducer, useRef, useState } from 'react'
import { ChevronRight, MoreVertical, Pin, Radio } from 'lucide-react'
import { Cover } from '../atoms/Cover'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { NowBars, ProgressFill, TrackRow } from './ListRow'
import { useNav, useOpenItem } from '../../nav'
import { longPress } from '../../hooks/gestures'
import { useLoad } from '../../hooks/useLoad'
import { QUICK_PICKS, onPinChange } from '../../api/music'
import { getCollection, getRadio } from '../../api/source'
import { playList, setShuffle, toggle, usePlayer } from '../../api/player'
import { t } from '../../i18n'
import type { MediaItem, Shelf as ShelfData } from '../../types'
import styles from './Shelf.module.css'
import rowStyles from './ListRow.module.css'

/** Props карточек: list — соседи по полке, чтобы тап ставил в очередь её, а не один трек */
interface CardProps {
  item: MediaItem
  list?: MediaItem[]
}

function useItemActions({ item, list }: CardProps) {
  const open = useOpenItem()
  const nav = useNav()
  return {
    onClick: () => open(item, list),
    ...longPress(() => (item.track ? nav.openTrackMenu(item.track, { item }) : nav.openMediaMenu(item)), item.track?.thumbnail ?? item.thumbnail),
  }
}

/** Подпись: у того, что открывается страницей (альбом, плейлист, артист), стрелка, чтобы не путать с воспроизведением */
function ItemTitle({ item, className }: { item: MediaItem; className: string }) {
  return (
    <div className={className}>
      <span>{item.title}</span>
      {!item.track && <ChevronRight size={14} strokeWidth={2.5} className={styles.chevron} />}
    </div>
  )
}

export function MediaCard(props: CardProps) {
  const { item } = props
  const round = item.kind === 'artist'
  const { queue, index } = usePlayer()
  const now = !!item.track && queue[index]?.videoId === item.track.videoId
  const actions = useItemActions(props)
  return (
    // Повторный тап по играющему треку ставит паузу, как у плиток «Listen again» на главной
    <div className={`${styles.card} ${round ? styles.center : ''}`} {...actions} onClick={now ? toggle : actions.onClick}>
      <div className={`${styles.coverWrap} ${round ? styles.coverRound : ''}`}>
        <Cover src={item.thumbnail} round={round} className={styles.cover} />
        {now && <div className={styles.tileFill}><ProgressFill /></div>}
        {now && <NowBars className={styles.tileBars} />}
        {item.pinned && <span className={styles.pin} aria-label={t('Pinned')}><Pin size={12} fill="currentColor" /></span>}
      </div>
      <ItemTitle item={item} className={styles.title} />
      {item.subtitle && <div className={styles.subtitle}>{item.subtitle}</div>}
    </div>
  )
}

/** Плитка сетки «Listen again»: только картинка с подписью поверх, как в YT Music */
function GridTile(props: CardProps) {
  const { item } = props
  const { queue, index } = usePlayer()
  const now = !!item.track && queue[index]?.videoId === item.track.videoId
  const actions = useItemActions(props)
  return (
    // повторный тап по играющей песне ставит паузу, как у строк
    <div className={`${styles.tile} ${item.kind === 'artist' ? styles.tileRound : ''}`} {...actions} onClick={now ? toggle : actions.onClick}>
      <Cover src={item.thumbnail} round={item.kind === 'artist'} className={styles.tileCover} />
      {now && <div className={styles.tileFill}><ProgressFill /></div>}
      {now && <NowBars className={styles.tileBars} />}
      <ItemTitle item={item} className={styles.tileTitle} />
      {item.pinned && <span className={styles.pin} aria-label={t('Pinned')}><Pin size={12} fill="currentColor" /></span>}
    </div>
  )
}

/** Daily discover: квадрат-обложка, название сверху, подпись снизу, как в приложении YT Music */
function DiscoverCard(props: CardProps) {
  const { item } = props
  return (
    <div className={`${styles.card} ${styles.discover}`} {...useItemActions(props)}>
      <Cover src={item.thumbnail} className={styles.discoverCover} />
      <div className={styles.discoverTitle}>{item.title}</div>
      {item.subtitle && <div className={styles.discoverSub}>{item.subtitle}</div>}
    </div>
  )
}

/** Однажды попал в зону ~экрана от прокрутки страницы: так треки карточки грузятся, только когда до неё докрутили */
function useNear(ref: React.RefObject<HTMLElement | null>) {
  const [near, setNear] = useState(false)
  useEffect(() => {
    const el = ref.current
    if (!el || near) return
    // карточки правее видимой обрезает горизонтальный скроллер, они подгрузятся при пролистывании
    const io = new IntersectionObserver(([e]) => e.isIntersecting && setNear(true), {
      root: el.closest('[data-scroll]'),
      rootMargin: '0px 0px 800px 0px',
    })
    io.observe(el)
    return () => io.disconnect()
  }, [near])
  return near
}

const PREVIEW = 3

/** From your library: крупная карточка альбома/плейлиста с первыми треками и кнопками Play/Radio */
function LibraryCard(props: CardProps) {
  const { item } = props
  const ref = useRef<HTMLDivElement>(null)
  const nav = useNav()
  const kind = item.kind as 'album' | 'playlist'
  // тот же ключ, что у страницы коллекции: открытие карточки после этого мгновенное
  const col = useLoad(useNear(ref) ? `collection:${item.id}` : null, () => getCollection(item.id, kind))
  const tracks = col.data?.tracks.items ?? []
  const count = /\d (songs?|tracks?)$/.test(item.subtitle) ? '' : col.data?.meta.match(/[\d,]+ (songs?|tracks?)/)?.[0]
  const play = (i: number) => { setShuffle(false); playList(tracks, i) }
  const radio = async () => {
    try { setShuffle(false); playList([tracks[0], ...await getRadio(tracks[0].videoId)]) } catch { nav.toast(t('Could not start radio')) }
  }
  return (
    <div ref={ref} className={styles.libCard}>
      <div className={styles.libHead} {...useItemActions(props)}>
        <Cover src={item.thumbnail} className={styles.libCover} />
        <div className={styles.libText}>
          <ItemTitle item={item} className={styles.title} />
          <div className={styles.subtitle}>{item.subtitle}</div>
          {count && <div className={styles.subtitle}>{count}</div>}
        </div>
      </div>
      <div className={styles.libTracks}>
        {tracks.length
          ? tracks.slice(0, PREVIEW).map((t, i) => <TrackRow key={t.videoId + i} track={t} onClick={() => play(i)} />)
          : col.error ? <div className={styles.libEmpty}>{t('Could not load tracks')}</div> : Array.from({ length: PREVIEW }, (_, i) => <div key={i} className={styles.libSkeleton} />)}
      </div>
      <div className={styles.libActions}>
        <button className={styles.libPlay} disabled={!tracks.length} onClick={() => play(0)}><StrictPlayIcon playing={false} size={18} /> {t('Play')}</button>
        <button className={styles.libRadio} disabled={!tracks.length} onClick={radio}><Radio size={18} /> {t('Radio')}</button>
      </div>
    </div>
  )
}

const chunk = <T,>(list: T[], size: number) =>
  Array.from({ length: Math.ceil(list.length / size) }, (_, i) => list.slice(i * size, i * size + size))

/** Сетка 3×3 постранично: снап по одной странице, точки снизу показывают, что можно листать */
function GridPager({ items }: { items: MediaItem[] }) {
  const [, bump] = useReducer((n: number) => n + 1, 0)
  // закрепление меняют из меню, а главная отдаёт его с задержкой в секунды: правим элементы на месте
  useEffect(() => onPinChange((id, pinned) => {
    const hit = items.filter(i => i.id === id)
    hit.forEach(i => { i.pinned = pinned || undefined })
    if (hit.length) bump()
  }), [items])
  // закреплённые первыми, как у YouTube; sort стабильный, порядок остальных сохраняется
  const sorted = [...items].sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned))
  const pages = chunk(sorted, 9)
  const [page, setPage] = useState(0)
  const ref = useRef<HTMLDivElement>(null)
  return (
    <>
      <div
        ref={ref}
        className={`${styles.scroller} ${styles.pager}`}
        onScroll={e => setPage(Math.round(e.currentTarget.scrollLeft / e.currentTarget.clientWidth))}
      >
        {pages.map((p, i) => (
          <div key={i} className={styles.gridPage}>
            {/* без list: песня из Listen again играет радио от себя, как у YouTube и на ПК, а не соседей по сетке */}
            {p.map(item => <GridTile key={item.kind + item.id} item={item} />)}
          </div>
        ))}
      </div>
      {pages.length > 1 && (
        <div className={styles.dots}>
          {pages.map((_, i) => (
            <button
              key={i}
              className={`${styles.dot} ${i === page ? styles.dotOn : ''}`}
              aria-label={t('Page {n}', { n: i + 1 })}
              onClick={() => ref.current?.scrollTo({ left: i * ref.current.clientWidth, behavior: 'smooth' })}
            />
          ))}
        </div>
      )}
    </>
  )
}

export function Shelf({ shelf }: { shelf: ShelfData }) {
  const open = useOpenItem()
  const nav = useNav()
  const more = shelf.more
  return (
    <section className={styles.shelf}>
      {shelf.strapline && <div className={styles.strapline}>{shelf.strapline}</div>}
      {shelf.title && (
        <h2 className={styles.heading}>
          {more
            ? <button className={styles.headingLink} onClick={() => nav.push({ type: 'browse', ...more })}>{t(shelf.title)}<ChevronRight size={22} /></button>
            : t(shelf.title)}
        </h2>
      )}
      {shelf.layout === 'grid' && <GridPager items={shelf.items} />}
      {shelf.layout === 'rows' && (
        <div className={`${styles.scroller} ${styles.paged}`}>
          {/* колонки по 4 трека листаются вбок */}
          {chunk(shelf.items, 4).map((column, i) => (
            <div key={i} className={styles.rowColumn}>
              {/* Quick picks у YouTube: тап запускает радио от трека; прочие полки строк играют свои треки подряд */}
              {column.map(item => <TrackRow key={item.id} track={item.track!} item={item} onClick={() => open(item, shelf.title === QUICK_PICKS ? undefined : shelf.items)} />)}
            </div>
          ))}
        </div>
      )}
      {shelf.layout === 'carousel' && (
        <div className={styles.scroller}>
          {shelf.items.map(item => <MediaCard key={item.kind + item.id} item={item} list={shelf.items} />)}
        </div>
      )}
      {shelf.layout === 'discover' && (
        <div className={styles.scroller}>
          {shelf.items.map(item => <DiscoverCard key={item.kind + item.id} item={item} list={shelf.items} />)}
        </div>
      )}
      {shelf.layout === 'library' && (
        <div className={`${styles.scroller} ${styles.libScroller}`}>
          {shelf.items.map(item => item.kind === 'album' || item.kind === 'playlist'
            ? <LibraryCard key={item.kind + item.id} item={item} list={shelf.items} />
            : <MediaCard key={item.kind + item.id} item={item} list={shelf.items} />)}
        </div>
      )}
    </section>
  )
}

const repeat = (n: number, render: (i: number) => React.ReactNode) => Array.from({ length: n }, (_, i) => render(i))

/** Строка трека до загрузки: разметка ListRow, вместо обложки и текста плашки */
function RowSkeleton() {
  return (
    <div className={rowStyles.row}>
      <div className={styles.skelCover} />
      <div className={rowStyles.text}>
        <div className={styles.skelTitle} />
        <div className={styles.skelSub} />
      </div>
      <span className={`${rowStyles.more} ${styles.skelMore}`}><MoreVertical size={20} /></span>
    </div>
  )
}

/** Полка до загрузки: те же классы раскладки, что у настоящей, поэтому размеры и отступы не разъедутся.
 *  title не задан: заголовок тоже плашкой (полки из подгрузки, чьё имя ещё неизвестно) */
export function ShelfSkeleton({ layout, title, strapline, more }: {
  layout: 'grid' | 'rows' | 'carousel'
  title?: string
  strapline?: string
  more?: boolean
}) {
  return (
    <section className={styles.shelf} aria-hidden>
      {strapline && <div className={styles.strapline}>{strapline}</div>}
      <h2 className={styles.heading}>
        {!title ? <span className={styles.skelHeading} />
          : more ? <span className={styles.headingLink}>{title}<ChevronRight size={22} /></span>
          : title}
      </h2>
      {layout === 'grid' && (
        <>
          <div className={`${styles.scroller} ${styles.pager}`}>
            <div className={styles.gridPage}>{repeat(9, i => <div key={i} className={styles.skelSquare} />)}</div>
          </div>
          <div className={styles.dots}>{repeat(3, i => <span key={i} className={`${styles.dot} ${i ? '' : styles.dotOn}`} />)}</div>
        </>
      )}
      {layout === 'rows' && (
        <div className={`${styles.scroller} ${styles.paged}`}>
          {/* вторая колонка выглядывает справа, как у настоящей полки */}
          {repeat(2, i => <div key={i} className={styles.rowColumn}>{repeat(4, j => <RowSkeleton key={j} />)}</div>)}
        </div>
      )}
      {layout === 'carousel' && (
        <div className={styles.scroller}>
          {repeat(4, i => (
            <div key={i} className={styles.card}>
              <div className={`${styles.cover} ${styles.skelSquare}`} />
              <div className={styles.skelTitle} />
              <div className={styles.skelSub} />
            </div>
          ))}
        </div>
      )}
    </section>
  )
}
