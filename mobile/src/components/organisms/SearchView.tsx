import { useEffect, useMemo, useRef, useState } from 'react'
import { ArrowLeft, ArrowUpLeft, ChevronRight, Clock, MoreVertical, Radio, Search, Shuffle, X } from 'lucide-react'
import { Cover } from '../atoms/Cover'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { MediaRow, NowBars } from '../molecules/ListRow'
import { EmptyState, ErrorState, Spinner } from '../atoms/Status'
import { useLoad } from '../../hooks/useLoad'
import { longPress, warmCover } from '../../hooks/gestures'
import {
  getArtist,
  getArtistRadio,
  getCollection,
  getPlaylistQueue,
  getRadio,
  getRichSuggestions,
  searchRich,
  useMode,
  type SearchFilter,
} from '../../api/source'
import {
  addSearchHistory,
  clearSearchHistory,
  getSearchHistory,
  mergeSuggestions,
  removeSearchHistory,
} from '../../api/searchRich'
import { playCollection, playList, playTrack, setShuffle, toggle, usePlayer } from '../../api/player'
import { useNav, useOpenItem } from '../../nav'
import { t } from '../../i18n'
import type { MediaItem, SearchSuggestionItem, SearchTopResult } from '../../types'
import styles from './SearchView.module.css'

const FILTERS: { type: SearchFilter; label: string }[] = [
  { type: 'all', label: 'All' },
  { type: 'song', label: 'Songs' },
  { type: 'album', label: 'Albums' },
  { type: 'artist', label: 'Artists' },
  { type: 'playlist', label: 'Playlists' },
  { type: 'video', label: 'Videos' },
]

function TopResultCard({ top }: { top: SearchTopResult }) {
  const { item } = top
  const open = useOpenItem()
  const nav = useNav()
  const { queue, index, playing } = usePlayer()
  const [busy, setBusy] = useState(false)

  const isTrack = !!item.track
  const isArtist = item.kind === 'artist'
  const isCollection = item.kind === 'album' || item.kind === 'playlist'
  const now = isTrack && queue[index]?.videoId === item.track!.videoId
  const label = top.label ? t(top.label) : ''
  const meta = top.meta && top.meta !== top.label ? top.meta : ''

  const openMenu = () => {
    if (item.track) nav.openTrackMenu(item.track, { item })
    else nav.openMediaMenu(item)
  }

  const runAction = async (fn: () => Promise<void>, errorKey: string) => {
    if (busy) return
    setBusy(true)
    try {
      await fn()
    } catch {
      nav.toast(t(errorKey))
    } finally {
      setBusy(false)
    }
  }

  const handlePrimaryPlay = () => {
    if (isTrack) {
      if (now) toggle()
      else playTrack(item.track!)
      return
    }
    if (isArtist) {
      void runAction(async () => {
        if (top.playPlaylistId) {
          const page = await getPlaylistQueue(top.playPlaylistId, false)
          if (page.items.length) { setShuffle(false); playList(page.items, 0, null, page.next); return }
        }
        const artist = await getArtist(item.id)
        const source = artist.songs ?? artist.shuffle
        const topTracks = artist.topSongs.map(s => s.track).filter((tr): tr is NonNullable<typeof tr> => !!tr)
        if (source) {
          await playCollection(source, await getPlaylistQueue(source, false), false)
        } else if (topTracks.length) {
          setShuffle(false)
          playList(topTracks, 0)
        } else {
          nav.push({ type: 'artist', id: item.id })
        }
      }, 'Could not load tracks')
      return
    }
    if (isCollection) {
      void runAction(async () => {
        if (top.playPlaylistId) {
          const page = await getPlaylistQueue(top.playPlaylistId, false)
          if (page.items.length) { setShuffle(false); playList(page.items, 0, null, page.next); return }
        }
        const col = await getCollection(item.id, item.kind as 'album' | 'playlist')
        await playCollection(item.id, col.tracks, false)
      }, 'Could not load tracks')
      return
    }
    open(item)
  }

  const handleSecondary = () => {
    if (isTrack) {
      void runAction(async () => {
        const nextTracks = await getRadio(item.track!.videoId)
        setShuffle(false)
        playList([item.track!, ...nextTracks], 0)
      }, 'Could not start radio')
      return
    }
    if (isArtist) {
      void runAction(async () => {
        if (top.radioPlaylistId) {
          const page = await getPlaylistQueue(top.radioPlaylistId, false)
          if (page.items.length) { setShuffle(false); playList(page.items, 0, null, page.next); return }
        }
        const artist = await getArtist(item.id)
        const page = await getArtistRadio(artist)
        if (page.items.length) { setShuffle(false); playList(page.items, 0, null, page.next) }
      }, 'Could not start radio')
      return
    }
    if (isCollection) {
      void runAction(async () => {
        if (top.playPlaylistId) {
          const page = await getPlaylistQueue(top.playPlaylistId, true)
          if (page.items.length) { setShuffle(true); playList(page.items, 0, null, page.next); return }
        }
        const col = await getCollection(item.id, item.kind as 'album' | 'playlist')
        await playCollection(item.id, col.tracks, true)
      }, 'Could not load tracks')
    }
  }

  return (
    <section className={styles.section}>
      <h2 className={styles.sectionHeading}>{t('Top result')}</h2>
      <div className={styles.topCard}>
        <div
          className={styles.topHead}
          onClick={() => (now ? toggle() : open(item))}
          {...longPress(openMenu, item.thumbnail)}
        >
          <div className={`${styles.topCoverBox} ${isArtist ? styles.round : ''}`}>
            <Cover src={item.thumbnail} size={76} round={isArtist} />
            {now && <NowBars />}
          </div>
          <div className={styles.topInfo}>
            <div className={styles.topTitle}>
              <span>{item.title}</span>
              {!isTrack && <ChevronRight size={18} className={styles.topChevron} />}
            </div>
            {(label || meta) && (
              <div className={styles.topMeta}>
                {label && <span className={styles.badge}>{label}</span>}
                {meta && <span className={styles.topMetaText}>{meta}</span>}
              </div>
            )}
          </div>
          <button
            type="button"
            className={styles.topMore}
            aria-label={t('More')}
            onPointerDown={() => warmCover(item.thumbnail)}
            onClick={e => { e.stopPropagation(); openMenu() }}
          >
            <MoreVertical size={20} />
          </button>
        </div>

        {(isTrack || isArtist || isCollection) && (
          <div className={styles.topActions}>
            <button type="button" className={styles.actionPrimary} disabled={busy} onClick={handlePrimaryPlay}>
              <StrictPlayIcon playing={now && playing} size={16} />
              <span>{t(now && playing ? 'Pause' : 'Play')}</span>
            </button>
            <button type="button" className={styles.actionSecondary} disabled={busy} onClick={handleSecondary}>
              {isCollection ? <Shuffle size={16} /> : <Radio size={16} />}
              <span>{t(isCollection ? 'Shuffle' : 'Radio')}</span>
            </button>
          </div>
        )}

        {top.related && top.related.length > 0 && (
          <div className={styles.topRelated}>
            {top.related.map(rel => <MediaRow key={rel.kind + rel.id} item={rel} />)}
          </div>
        )}
      </div>
    </section>
  )
}

function EntitySuggestionRow({
  item,
  label,
  onSelect,
}: {
  item: MediaItem
  label?: string
  onSelect: (item: MediaItem) => void
}) {
  const nav = useNav()
  const { queue, index } = usePlayer()
  const isTrack = !!item.track
  const isArtist = item.kind === 'artist'
  const now = isTrack && queue[index]?.videoId === item.track!.videoId
  const badgeText = label ? t(label) : ''
  const sub = item.subtitle && item.subtitle !== label ? item.subtitle : ''

  const openMenu = () => {
    if (item.track) nav.openTrackMenu(item.track, { item })
    else nav.openMediaMenu(item)
  }

  return (
    <div
      className={styles.entityRow}
      onClick={() => (now ? toggle() : onSelect(item))}
      {...longPress(openMenu, item.thumbnail)}
    >
      <div className={styles.entityCoverBox}>
        <Cover src={item.thumbnail} size={46} round={isArtist} />
        {now && <NowBars />}
      </div>
      <div className={styles.entityText}>
        <div className={`${styles.entityTitle} ${now ? styles.entityActive : ''}`}>{item.title}</div>
        {(badgeText || sub) && (
          <div className={styles.entitySubRow}>
            {badgeText && <span className={styles.badge}>{badgeText}</span>}
            {sub && <span className={styles.entitySub}>{sub}</span>}
          </div>
        )}
      </div>
      {isTrack ? (
        <button
          type="button"
          className={styles.rowAction}
          aria-label={t('More')}
          onPointerDown={() => warmCover(item.thumbnail)}
          onClick={e => { e.stopPropagation(); openMenu() }}
        >
          <MoreVertical size={18} />
        </button>
      ) : (
        <ChevronRight size={18} className={styles.dim} />
      )}
    </div>
  )
}

export function SearchView() {
  const [input, setInput] = useState('')
  const [query, setQuery] = useState('')
  const [type, setType] = useState<SearchFilter>('all')
  const [history, setHistory] = useState<string[]>(() => getSearchHistory())
  const [remoteSuggestions, setRemoteSuggestions] = useState<SearchSuggestionItem[]>([])
  const inputRef = useRef<HTMLInputElement>(null)
  const nav = useNav()
  const open = useOpenItem()
  const mode = useMode()

  const activeType: SearchFilter = mode === 'yandex' && type === 'video' ? 'all' : type
  const trimmedInput = input.trim()
  const typing = trimmedInput !== query

  const results = useLoad(
    query ? `search-rich:${mode}:${activeType}:${query}` : null,
    () => searchRich(query, activeType),
  )

  // не autoFocus: фокус посреди въезда страницы (translateX) заставляет WebView прокрутить корень вбок,
  // и все приложение уезжает влево. Фокусируем после анимации и без прокрутки
  useEffect(() => {
    const el = inputRef.current!
    const anim = el.closest('[data-scroll]')?.getAnimations()[0]
    const focus = () => el.focus({ preventScroll: true })
    if (anim) anim.finished.then(focus, () => {})
    else focus()
  }, [])

  useEffect(() => {
    if (mode === 'yandex' && type === 'video') setType('all')
  }, [mode, type])

  useEffect(() => {
    if (!trimmedInput || !typing) {
      setRemoteSuggestions([])
      return
    }
    let alive = true
    const timer = setTimeout(() => {
      getRichSuggestions(trimmedInput).then(
        items => { if (alive) setRemoteSuggestions(items) },
        () => { if (alive) setRemoteSuggestions([]) },
      )
    }, 220)
    return () => {
      alive = false
      clearTimeout(timer)
    }
  }, [trimmedInput, typing, mode])

  const mergedSuggestions = useMemo(
    () => (typing && trimmedInput ? mergeSuggestions(trimmedInput, history, remoteSuggestions) : []),
    [typing, trimmedInput, history, remoteSuggestions],
  )

  const querySuggestions = useMemo(
    () => mergedSuggestions.filter((s): s is Extract<SearchSuggestionItem, { kind: 'query' }> => s.kind === 'query'),
    [mergedSuggestions],
  )
  const entitySuggestions = useMemo(
    () => mergedSuggestions.filter((s): s is Extract<SearchSuggestionItem, { kind: 'entity' }> => s.kind === 'entity'),
    [mergedSuggestions],
  )

  const submit = (raw: string) => {
    const q = raw.trim()
    setInput(q)
    setQuery(q)
    if (q) {
      setType('all')
      setHistory(addSearchHistory(q))
    }
    setRemoteSuggestions([])
    inputRef.current?.blur()
  }

  const selectEntity = (item: MediaItem) => {
    inputRef.current?.blur()
    open(item)
  }

  const showRecent = !trimmedInput && history.length > 0
  const data = results.data
  const hasResults = Boolean(data && (data.top || data.items.length > 0 || (data.sections && data.sections.length > 0)))

  return (
    <>
      <div className={`${styles.bar} top-bar-bg`}>
        <div className={styles.row}>
          <button type="button" className={styles.back} aria-label={t('Back')} onClick={nav.back}>
            <ArrowLeft size={24} />
          </button>
          <form className={styles.field} onSubmit={e => { e.preventDefault(); submit(input) }}>
            <Search size={18} className={styles.dim} />
            <input
              ref={inputRef}
              value={input}
              onChange={e => setInput(e.target.value)}
              placeholder={t(mode === 'yandex' ? 'Search Yandex Music' : 'Songs, artists, albums')}
              enterKeyHint="search"
              autoCorrect="off"
              autoCapitalize="off"
            />
            {input && (
              <button
                type="button"
                aria-label={t('Clear')}
                className={styles.dim}
                onClick={() => { setInput(''); inputRef.current?.focus() }}
              >
                <X size={18} />
              </button>
            )}
          </form>
        </div>
        {query && !typing && (
          <div className={styles.chips}>
            {FILTERS.filter(f => mode === 'youtube' || f.type !== 'video').map(f => (
              <button
                type="button"
                key={f.type}
                className={`${styles.chip} ${f.type === activeType ? styles.chipActive : ''}`}
                aria-pressed={f.type === activeType}
                onClick={() => setType(f.type)}
              >
                {t(f.label)}
              </button>
            ))}
          </div>
        )}
      </div>

      {/* Недавние запросы при пустом поле */}
      {showRecent && (
        <section className={styles.recentSection}>
          <div className={styles.recentHeader}>
            <h2 className={styles.recentTitle}>{t('Recent')}</h2>
            <button
              type="button"
              className={styles.clearBtn}
              aria-label={t('Clear recent searches')}
              onClick={() => setHistory(clearSearchHistory())}
            >
              {t('Clear')}
            </button>
          </div>
          {history.map(h => (
            <div key={h} className={styles.suggestionRow}>
              <button type="button" className={styles.suggestionMain} onClick={() => submit(h)}>
                <Clock size={18} className={styles.dim} />
                <span>{h}</span>
              </button>
              <button
                type="button"
                className={styles.rowAction}
                aria-label={t('Remove')}
                onClick={() => setHistory(removeSearchHistory(h))}
              >
                <X size={16} />
              </button>
            </div>
          ))}
        </section>
      )}

      {/* Подсказки при наборе: текстовые запросы + богатые карточки сущностей */}
      {typing && trimmedInput && (
        <div className={styles.suggestionsWrap}>
          {querySuggestions.map(s => (
            <div key={s.text} className={styles.suggestionRow}>
              <button type="button" className={styles.suggestionMain} onClick={() => submit(s.text)}>
                {s.fromHistory ? <Clock size={18} className={styles.dim} /> : <Search size={18} className={styles.dim} />}
                <span>{s.text}</span>
              </button>
              <button
                type="button"
                className={styles.rowAction}
                aria-label={t('Insert query')}
                onClick={() => { setInput(s.text + ' '); inputRef.current?.focus() }}
              >
                <ArrowUpLeft size={18} />
              </button>
            </div>
          ))}
          {querySuggestions.length > 0 && entitySuggestions.length > 0 && <div className={styles.divider} />}
          {entitySuggestions.map(s => (
            <EntitySuggestionRow
              key={s.item.kind + s.item.id}
              item={s.item}
              label={s.label}
              onSelect={selectEntity}
            />
          ))}
        </div>
      )}

      {/* Пустое состояние, когда поле пустое и истории нет */}
      {!showRecent && !typing && !query && (
        <EmptyState>{t(mode === 'yandex' ? 'Search Yandex Music' : 'Search YouTube Music')}</EmptyState>
      )}

      {/* Результаты поиска */}
      {!typing && query && (
        <div className={styles.results}>
          {results.loading && <Spinner />}
          {results.error && <ErrorState message={results.error} onRetry={results.reload} />}

          {!results.loading && !results.error && data?.correction && (
            <div className={styles.correction}>
              <span>{t('Did you mean')}:</span>
              <button type="button" className={styles.correctionLink} onClick={() => submit(data.correction!)}>
                {data.correction}
              </button>
            </div>
          )}

          {!results.loading && !results.error && data && !hasResults && (
            <EmptyState>{t('Nothing found')}</EmptyState>
          )}

          {!results.loading && !results.error && data?.top && <TopResultCard top={data.top} />}

          {!results.loading && !results.error && activeType === 'all' && data?.sections?.map(sec => (
            <section key={sec.title} className={styles.section}>
              <h2 className={styles.sectionHeading}>
                {sec.filter && (mode === 'youtube' || sec.filter !== 'video') ? (
                  <button type="button" className={styles.sectionLink} onClick={() => setType(sec.filter!)}>
                    <span>{t(sec.title)}</span>
                    <ChevronRight size={20} />
                  </button>
                ) : t(sec.title)}
              </h2>
              {sec.items.map(item => <MediaRow key={item.kind + item.id} item={item} />)}
            </section>
          ))}

          {!results.loading && !results.error && activeType !== 'all' && data?.items.map(item => (
            <MediaRow key={item.kind + item.id} item={item} />
          ))}
        </div>
      )}
    </>
  )
}
