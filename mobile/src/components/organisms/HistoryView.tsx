import { useState } from 'react'
import { Trash2 } from 'lucide-react'
import { PageHeader, HeaderButton } from '../molecules/PageHeader'
import { ListRow, TrackRow } from '../molecules/ListRow'
import { EmptyState } from '../atoms/Status'
import { clearHistory, getHistory, getListenStats, rankStats, type StatItem, type StatMetric, type StatPeriod } from '../../api/history'
import { playList } from '../../api/player'
import { settings } from '../../api/settings'
import { useNav, useOpenArtist } from '../../nav'
import { t } from '../../i18n'
import styles from './LibraryView.module.css'
import own from './HistoryView.module.css'

// цвета долей, как у диаграммы десктопа; остальное серым
const COLORS = ['#60a5fa', '#10b981', '#f97316', '#ec4899', '#a855f7']
const TOP = COLORS.length
const SHOWN = 100

function dayLabel(ts: number): string {
  const d = new Date(ts)
  const days = Math.floor((new Date().setHours(0, 0, 0, 0) - new Date(ts).setHours(0, 0, 0, 0)) / 86400000)
  if (days === 0) return t('Today')
  if (days === 1) return t('Yesterday')
  return d.toLocaleDateString(settings.get().lang, { day: 'numeric', month: 'long', year: days > 300 ? 'numeric' : undefined })
}

/** 2 дня 5 ч, 12 ч 34 мин, 45 мин, 30 с */
function fmtListen(secs: number): string {
  const m = Math.floor(secs / 60), h = Math.floor(m / 60), d = Math.floor(h / 24)
  const parts = d ? [t('{n} d', { n: d }), h % 24 && t('{n} h', { n: h % 24 })]
    : h ? [t('{n} h', { n: h }), m % 60 && t('{n} min', { n: m % 60 })]
    : [m ? t('{n} min', { n: m }) : t('{n} s', { n: Math.round(secs) })]
  return parts.filter(Boolean).join(' ')
}

const playsOf = (n: number) => t('{count} plays', { n, count: n })

function Chips<T extends string>({ items, value, onChange }: { items: [T, string][]; value: T; onChange: (v: T) => void }) {
  return (
    <div className={own.chips}>
      {items.map(([v, label]) => (
        <button key={v} className={`${own.chip} ${v === value ? own.chipActive : ''}`} onClick={() => onChange(v)}>{label}</button>
      ))}
    </div>
  )
}

function Recent({ entries }: { entries: ReturnType<typeof getHistory> }) {
  const tracks = entries.map(e => e.track)
  return (
    <>
      {entries.length === 0 && <EmptyState>{t('Nothing played yet')}</EmptyState>}
      {entries.map((e, i) => (
        <div key={e.track.videoId}>
          {(i === 0 || dayLabel(entries[i - 1].playedAt) !== dayLabel(e.playedAt)) && <div className={styles.day}>{dayLabel(e.playedAt)}</div>}
          <TrackRow track={e.track} onClick={() => playList(tracks, i)} />
        </div>
      ))}
    </>
  )
}

/** Кольцо долей первых TOP строк по времени, остальное одной серой долей */
function Donut({ items, total }: { items: StatItem[]; total: number }) {
  let at = 0
  const stops = items.slice(0, TOP).map((item, i) => {
    const from = at
    at += item.secs / total * 100
    return `${COLORS[i]} ${from}% ${at}%`
  })
  return <div className={own.donut} style={{ background: `conic-gradient(${[...stops, `var(--hover) ${at}% 100%`].join(', ')})` }} />
}

function Charts() {
  const nav = useNav()
  const openArtist = useOpenArtist()
  const [period, setPeriod] = useState<StatPeriod>('month')
  const [metric, setMetric] = useState<StatMetric>('tracks')
  const entries = getListenStats(period)
  const items = rankStats(entries, metric).slice(0, SHOWN)
  const total = entries.reduce((s, e) => s + e.secs, 0)
  const plays = entries.reduce((s, e) => s + e.plays, 0)
  const open = (item: StatItem, i: number) => {
    if (metric === 'tracks') return playList(items.map(x => x.track), i)
    if (metric === 'artists') return openArtist({ name: item.title, id: item.id })
    if (item.id) nav.push({ type: 'collection', id: item.id, kind: 'album' })
  }
  return (
    <>
      <Chips<StatPeriod> items={[['week', t('Week')], ['month', t('Month')], ['season', t('3 months')], ['year', t('Year')], ['all', t('All time')]]} value={period} onChange={setPeriod} />
      <Chips<StatMetric> items={[['tracks', t('Tracks')], ['artists', t('Artists')], ['albums', t('Albums')]]} value={metric} onChange={setMetric} />
      {total === 0 ? <EmptyState>{t('Nothing played yet')}</EmptyState> : (
        <div className={own.summary}>
          <Donut items={items} total={total} />
          <div>
            <div className={own.total}>{fmtListen(total)}</div>
            <div className={own.totalSub}>{t('Listening time')}</div>
            <div className={own.totalSub}>{playsOf(plays)}</div>
          </div>
        </div>
      )}
      {items.map((item, i) => (
        <div key={item.key} className={own.chartRow}>
          <span className={own.count}>{i + 1}</span>
          <ListRow
            cover={item.track.thumbnail}
            round={metric === 'artists'}
            title={item.title}
            subtitle={[item.subtitle, playsOf(item.plays)].filter(Boolean).join(' • ')}
            badge={i < TOP && <span className={own.dot} style={{ background: COLORS[i] }} />}
            trailing={<span className={own.time}>{fmtListen(item.secs)}</span>}
            onClick={() => open(item, i)}
            onLongPress={metric === 'tracks' ? () => nav.openTrackMenu(item.track) : undefined}
          />
        </div>
      ))}
    </>
  )
}

export function HistoryView() {
  const [entries, setEntries] = useState(getHistory)
  const [tab, setTab] = useState<'recent' | 'charts'>('recent')
  return (
    <>
      <PageHeader
        title={t('History')}
        back
        actions={entries.length > 0 && (
          <HeaderButton label={t('Clear history')} onClick={() => { clearHistory(); setEntries([]) }}><Trash2 size={20} /></HeaderButton>
        )}
      />
      <div className={own.sub}>
        <Chips<'recent' | 'charts'> items={[['recent', t('Recent')], ['charts', t('Statistics')]]} value={tab} onChange={setTab} />
      </div>
      {tab === 'recent' ? <Recent entries={entries} /> : <Charts />}
    </>
  )
}
