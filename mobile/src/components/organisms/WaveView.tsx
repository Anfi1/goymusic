import { useEffect, useMemo, useState } from 'react'
import { AudioLines, Check, Heart, Loader2, Plus, SkipBack, SkipForward } from 'lucide-react'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { AppHeader } from './AppHeader'
import { Cover } from '../atoms/Cover'
import { Marquee } from '../atoms/Marquee'
import { ErrorState } from '../atoms/Status'
import { BottomSheet } from '../molecules/BottomSheet'
import { useLoad } from '../../hooks/useLoad'
import { SwipeCover } from '../molecules/SwipeCover'
import { CURATED, FOR_YOU, MOODS, MY_WAVE, curatedMix, getMixes, mixMoods, moodOf, prefetchCurated, prefetchStation, stationTracks, type Station } from '../../api/wave'
import { next, playList, prev, setShuffle, toggle, toggleLike, usePlayer } from '../../api/player'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import styles from './WaveView.module.css'

const WAVE = 'wave'
const ACTIVE_KEY = 'gm-wave'

// нумерованные миксы YouTube («My Mix 3»): переводим основу, номер оставляем
function stationTitle(title: string) {
  const [, base, n] = title.match(/^(.+ Mix) (\d+)$/) ?? []
  return base ? `${t(base)} ${n}` : t(title)
}

export function WaveView({ loggedIn, onAccount }: { loggedIn: boolean; onAccount: () => void }) {
  const nav = useNav()
  const { queue, index, playing, loading, liked, source } = usePlayer()
  const mixes = useLoad(loggedIn ? 'wave-mixes' : null, getMixes)
  const [activeId, setActiveId] = useState(() => localStorage.getItem(ACTIVE_KEY) ?? MY_WAVE.id)
  const [mood, setMood] = useState<string | null>(null)
  const [starting, setStarting] = useState<string | null>(null)
  const [curateOpen, setCurateOpen] = useState(false)
  const [picked, setPicked] = useState<string[]>([])

  const all = mixes.data ?? []
  const moods = useMemo(() => MOODS.filter(m => all.some(s => moodOf(s.title)?.id === m.id)), [all])
  const stations = [MY_WAVE, FOR_YOU, ...(all.length ? [CURATED] : []), ...all.filter(s => !mood || moodOf(s.title)?.id === mood)]
  const active = [MY_WAVE, FOR_YOU, CURATED, ...all].find(s => s.id === activeId) ?? MY_WAVE

  const waveActive = source === WAVE
  const track = waveActive ? queue[index] : undefined

  // первая страница выбранной станции заранее: список миксов уже пришёл, id супермикса известен
  useEffect(() => { if (mixes.data && !waveActive && active.kind !== 'curated') prefetchStation(active) }, [mixes.data, active.id])
  // «My mix» собирается тихо при первом открытии вкладки, дальше заготовка живёт до конца сессии
  useEffect(() => { if (mixes.data?.length) prefetchCurated(mixes.data) }, [mixes.data])

  const start = async (st: Station) => {
    setActiveId(st.id)
    localStorage.setItem(ACTIVE_KEY, st.id)
    setStarting(st.id)
    try {
      const page = st.kind === 'curated' ? await curatedMix(all) : await stationTracks(st)
      if (!page.items.length) return nav.toast(st.kind === 'foryou' ? t('Like a few songs and the wave will tune in') : st.kind === 'curated' ? t('No mixes for these moods') : t('Station is empty'))
      setShuffle(false)
      // дальше очередь сама дотягивает станцию страницами, а когда они кончатся, радио от последнего трека
      playList(page.items, 0, WAVE, page.next)
    } catch {
      nav.toast(navigator.onLine ? t('Could not start the station') : t("You're offline"))
    } finally {
      setStarting(null)
    }
  }

  const openCurate = () => {
    setPicked(mixMoods.get().ids.filter(id => moods.some(m => m.id === id)))
    setCurateOpen(true)
  }

  const build = () => {
    setCurateOpen(false)
    mixMoods.set({ ids: picked })
    start(CURATED)
  }

  return (
    <>
      <AppHeader loggedIn={loggedIn} onAccount={onAccount} />
      <div className={styles.wave}>
        <div className={styles.badge}>{stationTitle(active.title)}</div>

        <div className={styles.stage}>
          {track ? (
            // свайп обложки влево/вправо: следующий/предыдущий трек, как кнопки под ней
            <SwipeCover className={`${styles.art} ${playing || loading ? styles.artPlaying : ''}`} coverClassName={styles.cover} onClick={() => nav.openPlayer()} />
          ) : (
            <button className={`${styles.orb} ${starting ? styles.orbBusy : ''}`} onClick={() => start(active)} aria-label={t('Start wave')}>
              <span /><span /><span />
              <AudioLines size={44} />
            </button>
          )}
        </div>

        {track ? (
          <>
            {/* лайк справа от названия, как в большом плеере: ряд под ним остаётся симметричным вокруг play */}
            <div className={styles.meta}>
              <div className={styles.metaText}>
                <Marquee key={track.videoId} text={track.title} className={styles.title} />
                <Marquee key={`${track.videoId}-artist`} text={track.artist} className={styles.artist} />
              </div>
              <button
                className={`${styles.ctrl} ${liked ? styles.liked : ''}`}
                aria-label={liked ? t('Unlike') : t('Like')}
                disabled={liked == null}
                onClick={() => { navigator.vibrate?.(10); toggleLike() }}
              >
                <Heart size={24} fill={liked ? 'currentColor' : 'none'} />
              </button>
            </div>
            <div className={styles.controls}>
              <button className={styles.ctrl} aria-label={t('Previous')} onClick={prev}><SkipBack size={26} fill="currentColor" /></button>
              <button className={styles.main} aria-label={playing ? t('Pause') : t('Play')} onClick={toggle}>
                <StrictPlayIcon playing={playing} loading={loading} size={30} />
              </button>
              <button className={styles.ctrl} aria-label={t('Next')} onClick={next}><SkipForward size={26} fill="currentColor" /></button>
            </div>
          </>
        ) : (
          <p className={styles.hint}>{starting ? t('Tuning in') : t('Tap the wave to start')}</p>
        )}

        {mixes.error && <ErrorState message={mixes.error} onRetry={mixes.reload} />}

        <div className={styles.chips}>
          <button className={`${styles.chip} ${mood === null ? styles.chipOn : ''}`} onClick={() => setMood(null)}>{t('All')}</button>
          {moods.map(m => (
            <button
              key={m.id}
              className={`${styles.chip} ${mood === m.id ? styles.chipOn : ''}`}
              style={{ '--mood': m.color } as React.CSSProperties}
              onClick={() => setMood(cur => (cur === m.id ? null : m.id))}
            >
              {m.emoji} {t(m.label)}
            </button>
          ))}
          {all.length > 0 && (
            <button className={`${styles.chip} ${styles.curate}`} onClick={openCurate}><Plus size={14} /> {t('Curate')}</button>
          )}
        </div>

        <div className={styles.stations}>
          {stations.map(st => (
            <button
              key={st.id}
              className={`${styles.station} ${st.id === active.id ? styles.stationOn : ''}`}
              onClick={() => start(st)}
              disabled={starting !== null}
            >
              <span className={styles.stationThumb}>
                {st.thumbnail ? <Cover src={st.thumbnail} className={styles.stationCover} /> : <AudioLines size={26} />}
                {starting === st.id && <span className={styles.overlay}><Loader2 size={22} className={styles.spin} /></span>}
                {starting !== st.id && waveActive && playing && st.id === active.id && (
                  <span className={styles.overlay}><span className={styles.eq}><i /><i /><i /></span></span>
                )}
              </span>
              <span className={styles.stationTitle}>{stationTitle(st.title)}</span>
            </button>
          ))}
        </div>
      </div>

      {curateOpen && (
        <BottomSheet onClose={() => setCurateOpen(false)}>
          <div className={styles.sheetTitle}>{t('Build your mix')}</div>
          {moods.map(m => {
            const on = picked.includes(m.id)
            return (
              <button
                key={m.id}
                className={`${styles.moodRow} ${on ? styles.moodOn : ''}`}
                style={{ '--mood': m.color } as React.CSSProperties}
                onClick={() => setPicked(p => (on ? p.filter(x => x !== m.id) : [...p, m.id]))}
              >
                <span className={styles.check}>{on && <Check size={14} />}</span>
                <span>{m.emoji}</span>
                <span>{t(m.label)}</span>
              </button>
            )
          })}
          <button className={styles.build} disabled={!picked.length} onClick={build}>
            {picked.length ? t('Build mix ({n})', { n: picked.length }) : t('Build mix')}
          </button>
        </BottomSheet>
      )}
    </>
  )
}
