import { Fragment, useEffect, useRef, useState } from 'react'
import { FileAudio, Loader2, RotateCcw, Search, Volume2 } from 'lucide-react'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { BottomSheet, SheetAction } from '../molecules/BottomSheet'
import { ListRow } from '../molecules/ListRow'
import { SeekBar } from '../molecules/SeekBar'
import { EmptyState, ErrorState, Spinner } from '../atoms/Status'
import { useLoad } from '../../hooks/useLoad'
import { FILE_PREFIX, measureLoudnessDb, measureSource, removeOverride, setOverride, useOverride } from '../../api/overrides'
import { searchSoundCloud, scTrackId } from '../../api/soundcloud'
import { saveFile } from '../../api/offline'
import { isPreviewing, seekPreview, startPreview, stopPreview, usePreviewing, usePreviewProgress } from '../../api/preview'
import { audio, jump, usePlayer } from '../../api/player'
import { settings } from '../../api/settings'
import { useNav } from '../../nav'
import { fmtTime } from '../../utils/format'
import { t } from '../../i18n'
import type { Track } from '../../types'
import styles from './OverrideSheet.module.css'

const durationOf = (file: Blob) => new Promise<number>(done => {
  const a = new Audio(URL.createObjectURL(file))
  const finish = (d: number) => { URL.revokeObjectURL(a.src); done(Number.isFinite(d) ? Math.round(d) : 0) }
  a.onloadedmetadata = () => finish(a.duration)
  a.onerror = () => finish(0)
})

/** Перемотка варианта, который слушают: проверить, та ли это запись, по любому месту трека */
function PreviewSeek({ fallback }: { fallback: number }) {
  const { time, duration } = usePreviewProgress()
  return <SeekBar className={styles.seek} time={time} duration={duration || fallback} onSeek={seekPreview} />
}

/** Шторка замены источника: звук с SoundCloud или из файла, а YouTube продолжает учитывать исходный трек */
export function OverrideSheet({ track, onClose }: { track: Track; onClose: () => void }) {
  const nav = useNav()
  const { queue, index } = usePlayer()
  const current = useOverride(track.videoId)
  const [input, setInput] = useState(`${track.artist} ${track.title}`)
  const [query, setQuery] = useState(input)
  const [copying, setCopying] = useState(false)
  /** вариант, у которого идёт загрузка превью или замер громкости перед выбором */
  const [busy, setBusy] = useState<string | null>(null)
  const lastTap = useRef<string | null>(null)
  const picker = useRef<HTMLInputElement>(null)
  const withSc = settings.use(s => s.soundcloud)
  const previewing = usePreviewing()
  const results = useLoad(withSc ? `sc-search:${query}` : null, () => searchSoundCloud(query))

  // превью играет отдельным элементом: вместе со шторкой оно и должно умереть
  const close = () => { stopPreview(); onClose() }

  // трек сменился (автопереход): поиск и выбор относились к прежнему, закрываемся
  const [openedFor] = useState(track.videoId)
  useEffect(() => { if (track.videoId !== openedFor) close() }, [track.videoId])

  const apply = (fn: () => void, message: string) => {
    const playingNow = queue[index]?.videoId === track.videoId
    // трек перезапустится с новым источником, возобновлять его после превью незачем
    if (playingNow) stopPreview(false)
    fn()
    if (playingNow) jump(index)
    nav.toast(message)
    close()
  }

  // громкость SoundCloud меряем до выбора, иначе первый запуск замены сыграл бы с ориентиром;
  // после превью замер уже готов и выбор мгновенный
  const choose = async (v: Track) => {
    if (v.videoId === current?.videoId) return close()
    if (busy) return
    setBusy(v.videoId)
    const loudnessDb = await measureSource(v)
    setBusy(null)
    apply(() => setOverride(track, v, loudnessDb), t('Override saved'))
  }

  // превью ничего не применяет: звучит так, как зазвучит вариант после применения, с его громкостью
  const preview = async (v: Track) => {
    if (previewing === v.videoId) return stopPreview()
    lastTap.current = v.videoId
    setBusy(v.videoId)
    await startPreview(v)
    setBusy(b => (b === v.videoId ? null : b))
    // промис не отклоняется: ошибку видно по тому, что превью не началось, если за это время не выбрали другое
    if (lastTap.current === v.videoId && !isPreviewing(v)) nav.toast(t('Could not preview this source'))
  }

  const pickFile = async (file: File | undefined) => {
    if (!file) return
    setCopying(true)
    try {
      const ext = file.name.match(/\.\w+$/)?.[0] ?? ''
      const saved = saveFile(file, `${track.videoId}-${Date.now()}${ext}`)
      const duration = await durationOf(file)
      // громкость меряем один раз, здесь: файл уже копируется, а на пути воспроизведения decodeAudioData
      // стоил бы секунд на каждом запуске трека. Не удалось — перезапись всё равно сохраняется, референс
      const [copy, loudnessDb] = await Promise.all([saved, measureLoudnessDb(file, duration)])
      const alt = { videoId: FILE_PREFIX + copy.path, title: file.name, artist: t('Local file'), thumbnail: '', duration }
      apply(() => setOverride(track, alt, loudnessDb), t('Override saved'))
    } catch (e) {
      nav.toast(t('Could not copy the file: {error}', { error: e instanceof Error ? e.message : String(e) }))
      setCopying(false)
    }
  }

  // у треков с главной длительности нет: у играющего без замены берём её из плеера
  const playing = !current && queue[index]?.videoId === track.videoId && Number.isFinite(audio.duration)
  const base = track.duration || (playing ? Math.round(audio.duration) : 0)

  const duration = (v: Track, seconds = v.duration) => (
    <span className={styles.meta}>
      {scTrackId(v.videoId) && <span className={`${styles.source} ${styles.sc}`}>SC</span>}
      {v.preview && <span className={`${styles.source} ${styles.preview}`}>{t('Preview')}</span>}
      {/* длительность рядом с исходной подсвечена: скорее всего та же запись */}
      {seconds > 0 && <span className={`${styles.duration} ${v !== track && base && Math.abs(seconds - base) <= 3 ? styles.match : ''}`}>{fmtTime(seconds)}</span>}
    </span>
  )

  const listen = (v: Track) => {
    const on = previewing === v.videoId
    return (
      <>
        <button
          className={`${styles.listen} ${on ? styles.listening : ''}`}
          aria-label={on ? t('Stop preview') : t('Preview')}
          onClick={e => { e.stopPropagation(); preview(v) }}
        >
          {busy === v.videoId ? <Loader2 size={18} className={styles.spin} /> : on ? <Volume2 size={18} /> : <StrictPlayIcon playing={false} size={18} />}
        </button>
        {duration(v)}
      </>
    )
  }

  return (
    <BottomSheet onClose={close}>
      <div className={styles.title}>{t('Override source')}</div>
      <ListRow cover={track.thumbnail} title={track.title} subtitle={track.artist} onClick={() => {}} trailing={duration(track, base)} />
      {current && <>
        <div className={styles.label}>{t('Now plays')}</div>
        <ListRow cover={current.thumbnail || <FileAudio size={22} />} title={current.title} subtitle={current.artist} onClick={() => {}} trailing={listen(current)} />
        {previewing === current.videoId && <PreviewSeek fallback={current.duration} />}
        <SheetAction icon={<RotateCcw size={22} />} label={t('Use original')} onClick={() => apply(() => removeOverride(track.videoId), t('Original source restored'))} />
      </>}
      <input ref={picker} type="file" accept="audio/*" hidden onChange={e => pickFile(e.target.files?.[0])} />
      <SheetAction
        icon={copying ? <Loader2 size={22} className={styles.spin} /> : <FileAudio size={22} />}
        label={copying ? t('Copying file') : t('Choose file')}
        onClick={() => !copying && picker.current?.click()}
      />
      {withSc ? <>
        <form className={styles.field} onSubmit={e => { e.preventDefault(); setQuery(input.trim()) }}>
          <Search size={18} />
          <input value={input} onChange={e => setInput(e.target.value)} enterKeyHint="search" placeholder={t('Search SoundCloud')} />
        </form>
        {results.loading && <Spinner />}
        {results.error && <ErrorState message={results.error} onRetry={results.reload} />}
        {results.data?.length === 0 && <EmptyState>{t('Nothing found')}</EmptyState>}
        {results.data?.map(v => (
          <Fragment key={v.videoId}>
            <ListRow
              cover={v.thumbnail}
              title={v.title}
              subtitle={v.artist}
              active={v.videoId === current?.videoId}
              onClick={() => choose(v)}
              trailing={listen(v)}
            />
            {/* у выбранного варианта полоса уже стоит под Now plays */}
            {previewing === v.videoId && v.videoId !== current?.videoId && <PreviewSeek fallback={v.duration} />}
          </Fragment>
        ))}
      </> : <p className={styles.label}>{t('SoundCloud is disabled in Settings')}</p>}
    </BottomSheet>
  )
}