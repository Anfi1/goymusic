import { useMemo, useState } from 'react'
import { ChevronLeft, Disc3, Download, Gauge, ListEnd, ListMinus, ListPlus, Moon, Plus, Radio, Share2, Timer, TimerOff, Trash2, User } from 'lucide-react'
import { ContextMenu, MenuDivider, MenuItem, type MenuProps } from '../molecules/ContextMenu'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { Cover } from '../atoms/Cover'
import { ErrorState, Spinner } from '../atoms/Status'
import { addToQueue, playList, playNext, playTrack, removeAt, setSleepAt, setStopAtTrackEnd, streamQuality, toggleLike, usePlayer } from '../../api/player'
import { addToPlaylist, getPlaylistOptions } from '../../api/music'
import { getPanelTrack, getRadio, isTrackLiked, isYandexId, setLike, useLikedSet } from '../../api/source'
import { downloadTrack, removeDownload, useDownloadState } from '../../api/offline'
import { LikeToggle, PinToggle } from '../molecules/HeaderToggles'
import { useLoad } from '../../hooks/useLoad'
import { settings, updateSettings } from '../../api/settings'
import type { Quality, QualitySetting } from '../../api/quality'
import { artistsOf, useNav, useOpenArtist } from '../../nav'
import { linkFor, share } from '../../utils/share'
import { t } from '../../i18n'
import type { MediaItem, Track } from '../../types'
import styles from './PlaylistPicker.module.css'

/** onPick: свой обработчик выбора вместо добавления track (импорт из Spotify добавляет пачкой) */
export function PlaylistPicker({ track, onDone, onPick }: { track: Track; onDone: () => void; onPick?: (id: string, title: string) => void }) {
  const nav = useNav()
  const options = useLoad(`add-to:${track.videoId}`, () => getPlaylistOptions(track.videoId))
  const add = async (id: string, title: string) => {
    onDone()
    if (onPick) return onPick(id, title)
    try {
      await addToPlaylist(id, track.videoId)
      nav.toast(t('Added to {title}', { title }))
    } catch {
      nav.toast(t('Could not add to {title}', { title }))
    }
  }
  if (options.loading) return <Spinner size={22} />
  if (options.error) return <ErrorState message={options.error} onRetry={options.reload} />
  return (
    <div className={styles.list}>
      {options.data?.map(p => (
        <button key={p.id} className={styles.row} onClick={() => add(p.id, p.title)}>
          <Cover src={p.thumbnail} size={56} className={styles.cover} />
          <span className={styles.text}>
            <span className={styles.title}>{p.title}</span>
            {p.subtitle && <span className={styles.subtitle}>{p.subtitle}</span>}
          </span>
          <Plus size={20} className={styles.add} />
        </button>
      ))}
    </div>
  )
}

/** Источник состояния трека для шапки меню: играющий трек знает плеер, остальные — кэш лайков.
 *  Закрепление приходит с элементом ленты (Top songs, полки), с самим треком (альбом, очередь) или из панели (fallback). */
function useTrackState(track: Track, item?: MediaItem, fallback?: Track) {
  const { queue, index, liked } = usePlayer()
  useLikedSet()
  const current = queue[index]?.videoId === track.videoId && liked != null
  // цель закрепления обязана быть тем же объектом, который лежит в кэше страниц, иначе PinToggle не сохранит состояние
  const pinTarget = useMemo(() => {
    if (item?.pin) return item
    const source = track.pin ? track : fallback
    return source?.pin ? { pin: source.pin, pinned: item?.pinned ?? source.pinned } : null
  }, [item, track, fallback])
  const effectiveTrack = fallback?.liked && !track.liked ? { ...track, liked: fallback.liked, likeTargetId: track.likeTargetId ?? fallback.likeTargetId } : track
  return {
    liked: current ? liked : isTrackLiked(effectiveTrack),
    toggleLike: current ? toggleLike : (v: boolean) => setLike(track.videoId, v),
    pinTarget,
  }
}

/** Одинаковый набор кнопок в шапке меню для любого контекста */
function TrackActions({ track, item, fallback }: { track: Track; item?: MediaItem; fallback?: Track }) {
  const { liked, toggleLike, pinTarget } = useTrackState(track, item, fallback)
  return (
    <>
      <LikeToggle liked={liked} onToggle={toggleLike} />
      {pinTarget && <PinToggle id={item?.id ?? track.videoId} target={pinTarget} />}
    </>
  )
}

const SLEEP_MINUTES = [15, 30, 45, 60]
const NEXT_QUALITY: Record<QualitySetting, QualitySetting> = { auto: 'low', low: 'high', high: 'auto' }
const qualityName = (q: Quality) => q === 'low' ? t('Low') : t('High')

/** artists: открыть сразу выбор артиста (тап по строке артистов в плеере) */
export function TrackMenu({ track, queueIndex, item, artists: pickArtist, fromPlayer, ...menu }: { track: Track; queueIndex?: number; item?: MediaItem; artists?: boolean; fromPlayer?: boolean } & MenuProps) {
  const nav = useNav()
  const openArtist = useOpenArtist()
  const { stopAtTrackEnd, sleepAt } = usePlayer()
  const quality = settings.use(s => s.quality)
  const [sub, setSub] = useState<'playlist' | 'artists' | 'sleep' | null>(pickArtist ? 'artists' : null)
  const artists = artistsOf(track)
  const download = useDownloadState(track.videoId)
  const act = (fn: () => void) => () => { fn(); menu.onClose() }
  const back = <>
    <MenuItem icon={<ChevronLeft />} label={t('Back')} onClick={() => setSub(null)} />
    <MenuDivider />
  </>
  // у строк Top songs нет альбома, у сохранённых треков бывает не быть токенов закрепления: добираем при открытии меню,
  // один запрос на трек за сессию, чтобы меню было одинаковым в любом месте
  const yandex = isYandexId(track.videoId)
  const needsPanel = !yandex && (!track.albumId || !(item?.pin ?? track.pin))
  const panel = useLoad(needsPanel ? `panel-track:${track.videoId}` : null, () => getPanelTrack(track.videoId))
  const albumId = track.albumId ?? panel.data?.albumId
  const albumPending = !albumId && panel.loading
  const actions = <TrackActions track={track} item={item} fallback={panel.data ?? undefined} />
  const stopIn = (minutes: number, label: string) => {
    setSleepAt(minutes)
    menu.onClose()
    nav.toast(label)
  }
  return (
    <ContextMenu {...menu} header={{ cover: track.thumbnail, title: track.title, subtitle: track.artist, actions }}>
      {sub === 'playlist' ? <>
        {back}
        <PlaylistPicker track={track} onDone={menu.onClose} />
      </> : sub === 'artists' ? <>
        {!pickArtist && back}
        {artists.map(a => <MenuItem key={a.id ?? a.name} icon={<User />} label={a.name} onClick={act(() => openArtist(a, track.videoId))} />)}
      </> : sub === 'sleep' ? <>
        {back}
        {SLEEP_MINUTES.map(m => (
          <MenuItem key={m} icon={<Timer />} label={t('{n} minutes', { n: m })} onClick={() => stopIn(m, t('Sleep timer: {n} minutes', { n: m }))} />
        ))}
        <MenuItem
          icon={<Moon />}
          label={stopAtTrackEnd ? t('End of track: on') : t('End of track')}
          onClick={() => {
            setStopAtTrackEnd(!stopAtTrackEnd)
            menu.onClose()
            nav.toast(stopAtTrackEnd ? t('End of track cancelled') : t('Sleep timer: end of track'))
          }}
        />
        {(sleepAt != null || stopAtTrackEnd) && (
          <MenuItem icon={<TimerOff />} label={t('Turn off')} onClick={act(() => {
            setSleepAt(null)
            setStopAtTrackEnd(false)
            nav.toast(t('Sleep timer off'))
          })} />
        )}
      </> : <>
        {queueIndex == null && <MenuItem icon={<StrictPlayIcon playing={false} />} label={t('Play now')} onClick={act(() => playTrack(track))} />}
        <MenuItem icon={<ListPlus />} label={t('Play next')} onClick={act(() => { playNext(track); nav.toast(t('Will play next')) })} />
        <MenuItem icon={<ListEnd />} label={t('Add to queue')} onClick={act(() => { addToQueue(track); nav.toast(t('Added to queue')) })} />
        <MenuItem icon={<Radio />} label={t('Start radio')} onClick={act(async () => playList([track, ...await getRadio(track.videoId)]))} />
        {!yandex && <MenuItem icon={<Plus />} label={t('Add to playlist')} onClick={() => setSub('playlist')} />}
        {fromPlayer
          ? <>
            <MenuItem icon={<Timer />} label={t('Sleep timer')} onClick={() => setSub('sleep')} />
            <MenuItem
              icon={<Gauge />}
              label={t('Quality: {value}', { value: quality === 'auto' ? t('Auto ({value})', { value: qualityName(streamQuality()) }) : qualityName(quality) })}
              onClick={() => updateSettings({ quality: NEXT_QUALITY[quality] })}
            />
          </>
          : download === 'done'
            ? <MenuItem icon={<Trash2 />} label={t('Remove download')} onClick={act(() => { removeDownload(track.videoId) })} />
            : <MenuItem
              icon={download === 'downloading' ? <Spinner size={20} /> : <Download />}
              label={download === 'downloading' ? t('Saving') : t('Download')}
              disabled={download === 'downloading'}
              onClick={act(() => { downloadTrack(track).catch(e => nav.toast(t('Download failed: {error}', { error: e instanceof Error ? e.message : String(e) }))) })}
            />}
        {artists.length > 0 && (
          <MenuItem icon={<User />} label={t('Go to artist')} onClick={artists.length > 1 ? () => setSub('artists') : act(() => openArtist(artists[0], track.videoId))} />
        )}
        {/* строка остаётся и когда альбома не нашлось: пропав после загрузки, она дёргала бы меню */}
        {(albumId || needsPanel) && (
          <MenuItem
            icon={albumPending ? <Spinner size={20} /> : <Disc3 />}
            label={t('Go to album')}
            disabled={!albumId}
            onClick={act(() => nav.push({ type: 'collection', id: albumId!, kind: 'album' }))}
          />
        )}
        <MenuItem icon={<Share2 />} label={t('Share')} onClick={act(() => share(track.title, linkFor('song', track.videoId, track.albumId)))} />
        {queueIndex != null && <>
          <MenuDivider />
          <MenuItem icon={<ListMinus />} label={t('Remove from queue')} danger onClick={act(() => removeAt(queueIndex))} />
        </>}
      </>}
    </ContextMenu>
  )
}
