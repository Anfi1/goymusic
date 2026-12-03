import { useEffect, useRef, useState } from 'react'
import { Check, ChevronRight, Eye, Headphones, Plus, Radio, Shuffle, Users } from 'lucide-react'
import { PageHeader } from '../molecules/PageHeader'
import { TrackRow } from '../molecules/ListRow'
import { Shelf } from '../molecules/Shelf'
import { ErrorState, Spinner } from '../atoms/Status'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { useLoad } from '../../hooks/useLoad'
import { setSubscribed } from '../../api/music'
import { isChannelPage } from '../../api/ytChannel'
import { getArtist, getArtistRadio, getPlaylistQueue } from '../../api/source'
import { playCollection, playList, setShuffle } from '../../api/player'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import type { ArtistPage } from '../../types'
import shelf from '../molecules/Shelf.module.css'
import styles from './ArtistView.module.css'

const compact = new Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 1 })
// «37,832,052,435 views» → «37.8B views»
const shortViews = (v: string) => v.replace(/^[\d,]+/, n => compact.format(Number(n.replace(/,/g, ''))))

function SubscribeButton({ sub }: { sub: NonNullable<ArtistPage['subscription']> }) {
  const nav = useNav()
  const [on, setOn] = useState(sub.subscribed)
  const click = async () => {
    setOn(!on)
    try {
      await setSubscribed(sub.channelId, !on)
      sub.subscribed = !on
    } catch {
      setOn(on)
      nav.toast(t('Something went wrong, try again'))
    }
  }
  return (
    <button className={`${styles.subscribe} ${on ? styles.subscribed : ''}`} aria-pressed={on} onClick={click}>
      {on ? <><Check size={16} /> {t('Subscribed')}</> : <><Plus size={16} /> {t('Subscribe')} <span className={styles.count}>{sub.count}</span></>}
    </button>
  )
}

/** Шапка становится непрозрачной, когда картинка артиста уехала под неё */
function useScrolledPast(ref: React.RefObject<HTMLElement | null>, ready: boolean) {
  const [past, setPast] = useState(false)
  useEffect(() => {
    const el = ref.current
    const scroller = el?.closest('[data-scroll]')
    if (!el || !scroller) return
    const check = () => setPast(scroller.scrollTop > el.offsetHeight - 120)
    scroller.addEventListener('scroll', check, { passive: true })
    return () => scroller.removeEventListener('scroll', check)
  }, [ready])
  return past
}

export function ArtistView({ id }: { id: string }) {
  const nav = useNav()
  const artist = useLoad(`artist:${id}`, () => getArtist(id))
  const a = artist.data
  const channel = isChannelPage(a)
  const hero = useRef<HTMLDivElement>(null)
  const solid = useScrolledPast(hero, !!a)
  const [expanded, setExpanded] = useState(false)

  const top = a?.topSongs.map(i => i.track!) ?? []
  // без плейлиста всех песен (мелкие артисты) играем микс YouTube, а без него хотя бы топ
  const source = a?.songs ?? a?.shuffle
  const run = (fn: () => Promise<unknown>) => async () => {
    try { await fn() } catch { nav.toast(t('Could not load tracks')) }
  }
  const playTop = (i: number) => { setShuffle(false); playList(top, i) }
  const playAll = (shuffle: boolean) => run(async () =>
    playCollection(source ?? id, source ? await getPlaylistQueue(source, false) : { items: top }, shuffle))
  const radio = run(async () => {
    const q = await getArtistRadio(a!)
    if (q.items.length) { setShuffle(false); playList(q.items, 0, null, q.next) }
  })
  const songs = a?.songs

  return (
    <>
      <PageHeader back title={solid ? a?.name : undefined} className={`${styles.bar} ${solid ? styles.solid : ''}`} />
      {artist.loading && <Spinner />}
      {artist.error && <ErrorState message={artist.error} onRetry={artist.reload} />}
      {a && <>
        <div ref={hero} className={`${styles.hero} ${a.thumbnail ? '' : styles.noImage}`}>
          {a.thumbnail && <img src={a.thumbnail} alt="" className={styles.image} />}
          <h2 className={styles.name}>{a.name}</h2>
        </div>

        <div className={styles.info}>
          {(a.subtitle || a.views) && (
            <div className={styles.stats}>
              {a.subtitle && <span>{channel ? <Users size={15} /> : <Headphones size={15} />} {a.subtitle}</span>}
              {a.views && <span><Eye size={15} /> {shortViews(a.views)}</span>}
            </div>
          )}
          <div className={styles.actions}>
            {a.subscription && <SubscribeButton sub={a.subscription} />}
            <span className={styles.spacer} />
            {(a.radio || top.length > 0) && (
              <button className={styles.round} aria-label={t('Radio')} onClick={radio}><Radio size={20} /></button>
            )}
            {(source || top.length > 0) && <>
              <button className={styles.round} aria-label={t('Shuffle')} onClick={playAll(true)}><Shuffle size={20} /></button>
              <button className={styles.play} aria-label={t('Play')} onClick={playAll(false)}><StrictPlayIcon playing={false} size={24} /></button>
            </>}
          </div>
          {a.description && (
            <p className={`${styles.description} ${expanded ? styles.expanded : ''}`} onClick={() => setExpanded(!expanded)}>
              {a.description}
            </p>
          )}
        </div>

        {top.length > 0 && (
          <section className={shelf.shelf}>
            <h2 className={shelf.heading}>
              {songs
                ? <button className={shelf.headingLink} onClick={() => nav.push({ type: 'collection', id: songs, kind: 'playlist' })}>{channel ? t('Videos') : t('Top songs')}<ChevronRight size={22} /></button>
                : channel ? t('Videos') : t('Top songs')}
            </h2>
            {a.topSongs.map((item, i) => <TrackRow key={item.id} track={item.track!} item={item} onClick={() => playTop(i)} />)}
          </section>
        )}
        {channel && top.length === 0 && (
          <section className={shelf.shelf}>
            <h2 className={shelf.heading}>{t('Videos')}</h2>
            <p className={styles.empty}>{t('Nothing here yet')}</p>
          </section>
        )}
        {a.shelves.map((s, i) => <Shelf key={i} shelf={s} />)}
      </>}
    </>
  )
}
