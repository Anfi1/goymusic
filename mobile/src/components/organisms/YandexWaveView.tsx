import { useEffect, useState } from 'react'
import { AudioLines, Heart, Loader2, SkipBack, SkipForward } from 'lucide-react'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { AppHeader } from './AppHeader'
import { Cover } from '../atoms/Cover'
import { Marquee } from '../atoms/Marquee'
import { useLoad } from '../../hooks/useLoad'
import { MY_WAVE, getStations, getWaveSettings, setWaveSettings, stationPage, type WaveKey, type WaveSetting } from '../../api/yandexWave'
import { stationOfSource, stationSource } from '../../api/yandexTrack'
import { current, next, playList, prev, replaceUpcoming, setShuffle, toggle, toggleLike, usePlayer } from '../../api/player'
import { useNav } from '../../nav'
import { t, useLang } from '../../i18n'
import wave from './WaveView.module.css'
import styles from './YandexWaveView.module.css'

/** Запуск станции: общий для вкладки Волны и карточки на главной. Очередь дальше тянет станцию сама (player.extendWithRadio) */
export async function startStation(station: string, toast: (message: string) => void) {
  try {
    const page = await stationPage(station)
    if (!page.items.length) return toast(t('Station is empty'))
    setShuffle(false)
    playList(page.items, 0, stationSource(station), page.next)
  } catch {
    toast(navigator.onLine ? t('Could not start the station') : t("You're offline"))
  }
}

/** Сфера: в покое медленная, пока играет «Моя волна», крутится и дышит быстрее (--k множитель длительности) */
function Orb({ live, busy, playing, onClick }: { live: boolean; busy: boolean; playing: boolean; onClick: () => void }) {
  return (
    <button className={`${styles.orb} ${live ? styles.orbLive : ''}`} onClick={onClick} aria-label={playing ? t('Pause') : t('Start wave')}>
      <span className={styles.glow} />
      <span className={styles.blobs}><i /><i /><i /></span>
      <span className={styles.core} />
      <span className={styles.icon}><StrictPlayIcon playing={playing} loading={busy} size={56} /></span>
    </button>
  )
}

export function YandexWaveView({ loggedIn, onAccount }: { loggedIn: boolean; onAccount: () => void }) {
  const nav = useNav()
  const { playing, loading, liked, source } = usePlayer()
  const stations = useLoad('ya-stations', getStations)
  const [settings, setSettings] = useState<WaveSetting[]>([])
  const [starting, setStarting] = useState<string | null>(null)

  const playingStation = stationOfSource(source)
  const mine = playingStation === MY_WAVE
  const track = mine ? current() : undefined

  const lang = useLang()
  // названия вариантов приходят на языке запроса
  useEffect(() => { getWaveSettings().then(setSettings, () => {}) }, [lang])

  const start = async (station: string) => {
    setStarting(station)
    await startStation(station, nav.toast)
    setStarting(null)
  }

  const choose = async (key: WaveKey, value: string) => {
    setSettings(list => list.map(s => (s.key === key ? { ...s, value } : s)))
    try {
      setSettings(await setWaveSettings({ [key]: value }))
      // очередь набрана по прежним настройкам: хвост после текущего трека берём заново
      if (mine) {
        const page = await stationPage(MY_WAVE)
        replaceUpcoming(page.items, page.next)
      }
    } catch {
      nav.toast(t('Could not change the wave settings'))
      getWaveSettings().then(setSettings, () => {})
    }
  }

  const others = (stations.data ?? []).filter(s => s.id !== MY_WAVE)

  return (
    <>
      <AppHeader loggedIn={loggedIn} onAccount={onAccount} />
      <div className={wave.wave}>
        <div className={styles.stage}>
          <Orb
            live={mine && playing}
            busy={starting === MY_WAVE || (mine && loading)}
            playing={mine && playing}
            onClick={() => (mine ? toggle() : start(MY_WAVE))}
          />
        </div>

        {track ? (
          <>
            <div className={wave.meta}>
              <div className={wave.metaText}>
                <Marquee key={track.videoId} text={track.title} className={wave.title} />
                <Marquee key={`${track.videoId}-artist`} text={track.artist} className={wave.artist} />
              </div>
              <button
                className={`${wave.ctrl} ${liked ? wave.liked : ''}`}
                aria-label={liked ? t('Unlike') : t('Like')}
                disabled={liked == null}
                onClick={() => { navigator.vibrate?.(10); toggleLike() }}
              >
                <Heart size={24} fill={liked ? 'currentColor' : 'none'} />
              </button>
            </div>
            <div className={wave.controls}>
              <button className={wave.ctrl} aria-label={t('Previous')} onClick={prev}><SkipBack size={26} fill="currentColor" /></button>
              <button className={wave.ctrl} aria-label={t('Next')} onClick={next}><SkipForward size={26} fill="currentColor" /></button>
            </div>
          </>
        ) : (
          <p className={wave.hint}>{starting === MY_WAVE ? t('Tuning in') : t('My Wave')}</p>
        )}

        {settings.map(s => (
          <div key={s.key} className={styles.group}>
            <div className={styles.groupName}>{s.name}</div>
            <div className={wave.chips} style={{ paddingTop: 6, flexWrap: 'wrap' }}>
              {s.options.map(o => (
                <button key={o.value} className={`${wave.chip} ${s.value === o.value ? wave.chipOn : ''}`} onClick={() => choose(s.key, o.value)}>{o.name}</button>
              ))}
            </div>
          </div>
        ))}

        {others.length > 0 && (
          <div className={wave.stations}>
            {others.map(st => (
              <button key={st.id} className={`${wave.station} ${st.id === playingStation ? wave.stationOn : ''}`} onClick={() => start(st.id)} disabled={starting !== null}>
                <span className={wave.stationThumb}>
                  {st.thumbnail ? <Cover src={st.thumbnail} className={wave.stationCover} /> : <AudioLines size={26} />}
                  {starting === st.id && <span className={wave.overlay}><Loader2 size={22} className={wave.spin} /></span>}
                </span>
                <span className={wave.stationTitle}>{st.title}</span>
              </button>
            ))}
          </div>
        )}
      </div>
    </>
  )
}

/** Первая карточка главной в режиме Яндекса: запускает «Мою волну» */
export function MyWaveCard() {
  const nav = useNav()
  const { playing, source } = usePlayer()
  const [busy, setBusy] = useState(false)
  const mine = stationOfSource(source) === MY_WAVE
  const onClick = async () => {
    if (mine) return toggle()
    setBusy(true)
    await startStation(MY_WAVE, nav.toast)
    setBusy(false)
  }
  return (
    <button className={styles.card} onClick={onClick}>
      <span className={`${styles.cardOrb} ${mine && playing ? styles.orbLive : ''}`}><i /></span>
      <span className={styles.cardText}>
        <b>{t('My Wave')}</b>
        <small>{t('Music for you, every day')}</small>
      </span>
      <span className={styles.cardPlay}><StrictPlayIcon playing={mine && playing} loading={busy} size={22} /></span>
    </button>
  )
}
