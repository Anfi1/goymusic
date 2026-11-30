import { useEffect, useRef, useState } from 'react'
import { ArrowLeft, ArrowUpLeft, Search, X } from 'lucide-react'
import { MediaRow } from '../molecules/ListRow'
import { EmptyState, ErrorState, Spinner } from '../atoms/Status'
import { useLoad } from '../../hooks/useLoad'
import { getSuggestions, search, useMode, type SearchType } from '../../api/source'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import styles from './SearchView.module.css'

const TYPES: { type: SearchType; label: string }[] = [
  { type: 'song', label: 'Songs' },
  { type: 'album', label: 'Albums' },
  { type: 'artist', label: 'Artists' },
  { type: 'playlist', label: 'Playlists' },
  { type: 'video', label: 'Videos' },
]

export function SearchView() {
  const [input, setInput] = useState('')
  const [query, setQuery] = useState('')
  const [type, setType] = useState<SearchType>('song')
  const [suggestions, setSuggestions] = useState<string[]>([])
  const inputRef = useRef<HTMLInputElement>(null)
  const nav = useNav()
  const mode = useMode()
  const typing = input.trim() !== query

  const results = useLoad(query ? `search:${mode}:${type}:${query}` : null, () => search(query, type))

  // не autoFocus: фокус посреди въезда страницы (translateX) заставляет WebView прокрутить корень вбок,
  // и всё приложение уезжает влево. Фокусируем после анимации и без прокрутки
  useEffect(() => {
    const input = inputRef.current!
    const anim = input.closest('[data-scroll]')?.getAnimations()[0]
    const focus = () => input.focus({ preventScroll: true })
    if (anim) anim.finished.then(focus, () => {})
    else focus()
  }, [])

  useEffect(() => {
    const q = input.trim()
    if (!q || !typing) { setSuggestions([]); return }
    const timer = setTimeout(() => getSuggestions(q).then(setSuggestions, () => {}), 250)
    return () => clearTimeout(timer)
  }, [input, typing])

  const submit = (q: string) => {
    setInput(q)
    setQuery(q.trim())
    inputRef.current?.blur()
  }

  return (
    <>
      <div className={`${styles.bar} top-bar-bg`}>
        <div className={styles.row}>
          <button className={styles.back} aria-label={t('Back')} onClick={nav.back}><ArrowLeft size={24} /></button>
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
              <button type="button" aria-label={t('Clear')} className={styles.dim} onClick={() => { setInput(''); inputRef.current?.focus() }}>
                <X size={18} />
              </button>
            )}
          </form>
        </div>
        {query && !typing && (
          <div className={styles.chips}>
            {TYPES.filter(ty => mode === 'youtube' || ty.type !== 'video').map(ty => (
              <button key={ty.type} className={`${styles.chip} ${ty.type === type ? styles.chipActive : ''}`} onClick={() => setType(ty.type)}>
                {t(ty.label)}
              </button>
            ))}
          </div>
        )}
      </div>

      {typing && suggestions.map(s => (
        <button key={s} className={styles.suggestion} onClick={() => submit(s)}>
          <Search size={18} className={styles.dim} />
          <span>{s}</span>
          <ArrowUpLeft size={18} className={styles.dim} onClick={e => { e.stopPropagation(); setInput(s + ' '); inputRef.current?.focus() }} />
        </button>
      ))}

      {!typing && <>
        {!query && <EmptyState>{t(mode === 'yandex' ? 'Search Yandex Music' : 'Search YouTube Music')}</EmptyState>}
        {results.loading && <Spinner />}
        {results.error && <ErrorState message={results.error} onRetry={results.reload} />}
        {results.data?.length === 0 && <EmptyState>{t('Nothing found')}</EmptyState>}
        {results.data?.map(item => <MediaRow key={item.kind + item.id} item={item} />)}
      </>}
    </>
  )
}
