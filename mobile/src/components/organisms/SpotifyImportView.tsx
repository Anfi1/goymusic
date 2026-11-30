import { useState } from 'react'
import { Check, CheckCircle2, Circle, Heart, ListMusic, ListPlus, Loader2, RotateCcw, SearchX, X } from 'lucide-react'
import { PageHeader, HeaderButton } from '../molecules/PageHeader'
import { ListRow } from '../molecules/ListRow'
import { BottomSheet, SheetAction } from '../molecules/BottomSheet'
import { YandexLogin } from '../molecules/YandexLogin'
import { LoadMore } from '../atoms/Status'
import { Cover } from '../atoms/Cover'
import { PlaylistPicker } from './TrackMenu'
import {
  clearImport, exportImport, pickedIds, resumeMatching, setPick, startImport, useImportJob,
  type ExportTarget, type ImportJob, type ImportRow, type RowStatus,
} from '../../api/spotify'
import { fetchYandexLikes, signOutYandex, yandexAccount } from '../../api/yandex'
import { useNav } from '../../nav'
import { fmtTime } from '../../utils/format'
import { t } from '../../i18n'
import search from './SearchView.module.css'
import hero from './CollectionView.module.css'
import styles from './SpotifyImportView.module.css'

type Filter = 'all' | 'review' | 'missing' | 'matched'
const FILTERS: { type: Filter; label: string }[] = [
  { type: 'all', label: 'All' },
  { type: 'review', label: 'Review' },
  { type: 'missing', label: 'Not found' },
  { type: 'matched', label: 'Matched' },
]
const STEP = 60

export function SpotifyImportView() {
  const job = useImportJob()
  return (
    <>
      <PageHeader back title={t('Import music')} actions={job && job.exporting == null && (
        <HeaderButton label={t('New import')} onClick={clearImport}><RotateCcw size={22} /></HeaderButton>
      )} />
      {job ? <ImportJobView job={job} /> : <><LinkForm /><YandexSection /></>}
    </>
  )
}

function LinkForm() {
  const [link, setLink] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const load = () => {
    if (!link.trim() || busy) return
    setBusy(true)
    setError('')
    startImport(link).catch(e => { setError(e?.message ?? String(e)); setBusy(false) })
  }
  return (
    <div className={styles.form}>
      <div className={search.field}>
        <input
          value={link}
          onChange={e => setLink(e.target.value)}
          onKeyDown={e => e.key === 'Enter' && load()}
          placeholder="open.spotify.com/playlist/..."
          inputMode="url"
          autoCapitalize="off"
          autoCorrect="off"
        />
        {link && <button aria-label={t('Clear')} onClick={() => setLink('')}><X size={20} className={search.dim} /></button>}
      </div>
      <button className={`${hero.primary} ${styles.btn}`} disabled={!link.trim() || busy} onClick={load}>
        {busy ? <Loader2 size={18} className={styles.spin} /> : null} {t('Load')}
      </button>
      {error && <p className={styles.error}>{error}</p>}
      <p className={styles.hint}>
        {t('Paste a link to a public Spotify playlist or album. Tracks are matched on YouTube Music, then you can check doubtful matches and save them to a playlist or your likes.')}
      </p>
      <div className={styles.hint}>
        {t("Liked songs can't be shared in Spotify, so make a public playlist from them:")}
        <ol className={styles.steps}>
          {[
            'In Spotify on desktop or web, open Liked Songs and press Ctrl+A',
            'Right click, Add to playlist, New playlist',
            'Open the playlist, Share, make it public, copy the link',
            'Paste the link here',
          ].map(s => <li key={s}>{t(s)}</li>)}
        </ol>
      </div>
    </div>
  )
}

function YandexSection() {
  const account = yandexAccount.use(a => a)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  const importLikes = () => {
    setBusy(true)
    setError('')
    startImport(fetchYandexLikes).catch(e => { setError(e?.message ?? String(e)); setBusy(false) })
  }

  return (
    <div className={styles.form}>
      <h3 className={styles.section}>{t('Yandex Music likes')}</h3>
      {account.token ? <>
        <p className={styles.hint}>{t('Signed in as {name}', { name: account.login })}</p>
        <button className={`${hero.primary} ${styles.btn}`} disabled={busy} onClick={importLikes}>
          {busy ? <Loader2 size={18} className={styles.spin} /> : <Heart size={18} />} {t('Import likes')}
        </button>
        <button className={styles.link} onClick={signOutYandex}>{t('Sign out')}</button>
      </> : <YandexLogin hint={t('Sign in to import your liked tracks from Yandex Music. Your password is entered on the Yandex site, the app only gets access to the library.')} />}
      {error && <p className={styles.error}>{error}</p>}
    </div>
  )
}

function ImportJobView({ job }: { job: ImportJob }) {
  const nav = useNav()
  const [filter, setFilter] = useState<Filter>('all')
  const [shown, setShown] = useState(STEP)
  const [open, setOpen] = useState<number | null>(null)
  const [exportOpen, setExportOpen] = useState(false)
  const [picking, setPicking] = useState(false)

  const count = (s: RowStatus) => job.rows.filter(r => r.status === s).length
  const pending = count('pending')
  const done = job.rows.length - pending
  const ids = pickedIds(job)
  const firstPick = job.rows.find(r => r.pick != null)?.candidates[0]
  const rows = job.rows.map((r, i) => [r, i] as const).filter(([r]) => filter === 'all' || r.status === filter)
  const s = job.source

  const run = (target: ExportTarget) => {
    setExportOpen(false)
    exportImport(target).then(
      () => nav.toast(t(ids.length === 1 ? 'Imported {n} track' : 'Imported {n} tracks', { n: ids.length })),
      () => nav.toast(t('Import failed')),
    )
  }

  const status = job.exporting != null ? t('Adding {done} of {total}', { done: job.exporting, total: ids.length })
    : job.matching ? t('Matching {done} of {total}', { done, total: job.rows.length })
    : pending ? t('{n} tracks not checked yet', { n: pending })
    : t(s.kind === 'album' ? '{n} tracks from album' : s.kind === 'likes' ? '{n} liked tracks' : '{n} tracks from playlist', { n: job.rows.length })

  return (
    <>
      <div className={hero.hero}>
        <Cover src={s.thumbnail} className={`${hero.cover} ${styles.cover}`} />
        <h2 className={hero.title}>{s.title}</h2>
        {s.subtitle && <div className={hero.subtitle}>{s.subtitle}</div>}
        <div className={hero.meta}>{status}</div>
        {(job.matching || job.exporting != null) && (
          <div className={styles.bar}>
            <div style={{ width: `${100 * (job.exporting != null ? job.exporting / Math.max(1, ids.length) : done / job.rows.length)}%` }} />
          </div>
        )}
        <div className={hero.actions}>
          {!job.matching && pending > 0 && (
            <button className={hero.secondary} onClick={resumeMatching}><RotateCcw size={18} /> {t('Resume')}</button>
          )}
          {job.exported?.playlistId && job.exporting == null && (
            <button className={hero.secondary} onClick={() => nav.push({ type: 'collection', id: 'VL' + job.exported!.playlistId, kind: 'playlist' })}>
              <ListMusic size={18} /> {t('Open')}
            </button>
          )}
          <button className={`${hero.primary} ${styles.btn}`} disabled={!ids.length || job.matching || job.exporting != null} onClick={() => setExportOpen(true)}>
            <ListPlus size={18} /> {t('Import {n}', { n: ids.length })}
          </button>
        </div>
        {job.error && <p className={styles.error}>{job.error}</p>}
      </div>

      <div className={`${search.chips} ${styles.chips}`}>
        {FILTERS.map(f => (
          <button
            key={f.type}
            className={`${search.chip} ${f.type === filter ? search.chipActive : ''}`}
            onClick={() => { setFilter(f.type); setShown(STEP) }}
          >
            {t(f.label)} {f.type === 'all' ? job.rows.length : count(f.type)}
          </button>
        ))}
      </div>

      {rows.slice(0, shown).map(([r, i]) => <ResultRow key={i} row={r} onOpen={() => setOpen(i)} onToggle={() => setPick(i, r.pick == null ? 0 : null)} />)}
      {rows.length > shown && <LoadMore onVisible={() => setShown(n => n + STEP)} busy={false} />}

      {open != null && <CandidatesSheet service={s.service ?? 'Spotify'} row={job.rows[open]} onPick={p => { setPick(open, p); setOpen(null) }} onClose={() => setOpen(null)} />}
      {exportOpen && (
        <BottomSheet onClose={() => { setExportOpen(false); setPicking(false) }}>
          {picking && firstPick ? (
            <PlaylistPicker track={firstPick} onDone={() => setPicking(false)} onPick={id => run({ type: 'playlist', id })} />
          ) : <>
            <SheetAction icon={<ListPlus size={22} />} label={t('New playlist "{title}"', { title: s.title })} onClick={() => run({ type: 'new' })} />
            <SheetAction icon={<ListMusic size={22} />} label={t('Add to a playlist')} onClick={() => setPicking(true)} />
            <SheetAction icon={<Heart size={22} />} label={t('Add to liked songs')} onClick={() => run({ type: 'likes' })} />
          </>}
        </BottomSheet>
      )}
    </>
  )
}

function ResultRow({ row, onOpen, onToggle }: { row: ImportRow; onOpen: () => void; onToggle: () => void }) {
  const pick = row.pick != null ? row.candidates[row.pick] : undefined
  const artists = row.sp.artists.join(', ')
  return (
    <ListRow
      cover={pick?.thumbnail ?? (row.status === 'pending' ? <Loader2 size={20} className={styles.spin} /> : <SearchX size={22} />)}
      title={row.sp.title}
      // сомнительные показывают, что нашлось, остальные: артиста из Spotify
      subtitle={row.status === 'review' && pick ? t('Found: {title}, {artist}', { title: pick.title, artist: pick.artist }) : artists}
      onClick={() => row.status !== 'pending' && onOpen()}
      trailing={row.status !== 'pending' && row.candidates.length > 0 && (
        <button
          className={`${styles.toggle} ${pick ? styles.on : ''} ${row.status === 'review' ? styles.doubt : ''}`}
          aria-label={pick ? t('Exclude') : t('Include')}
          onClick={e => { e.stopPropagation(); onToggle() }}
        >
          {pick ? <CheckCircle2 size={22} /> : <Circle size={22} />}
        </button>
      )}
    />
  )
}

function CandidatesSheet({ service, row, onPick, onClose }: { service: string; row: ImportRow; onPick: (pick: number | null) => void; onClose: () => void }) {
  return (
    <BottomSheet onClose={onClose}>
      <div className={styles.sheetHead}>
        <div className={styles.sheetTitle}>{row.sp.title}</div>
        <div className={styles.sheetSub}>{service}: {row.sp.artists.join(', ')}{row.sp.duration ? `, ${fmtTime(row.sp.duration)}` : ''}</div>
      </div>
      {row.candidates.map((c, k) => (
        <ListRow
          key={c.videoId}
          cover={c.thumbnail}
          title={c.title}
          subtitle={[c.artist, c.album, c.duration ? fmtTime(c.duration) : ''].filter(Boolean).join(', ')}
          active={row.pick === k}
          onClick={() => onPick(k)}
          trailing={row.pick === k && <Check size={20} className={styles.picked} />}
        />
      ))}
      {row.candidates.length === 0 && <p className={styles.hint}>{t('Nothing similar on YouTube Music.')}</p>}
      <SheetAction icon={<X size={22} />} label={t("Don't import this track")} onClick={() => onPick(null)} />
    </BottomSheet>
  )
}
