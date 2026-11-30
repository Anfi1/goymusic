import { ListEnd, ListPlus, Radio, Share2, Shuffle } from 'lucide-react'
import { ContextMenu, MenuItem, type MenuProps } from '../molecules/ContextMenu'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { addToQueue, playCollection, playList, playNext, setShuffle } from '../../api/player'
import { getArtist, getArtistRadio, getCollection } from '../../api/source'
import { PinToggle, SaveToggle } from '../molecules/HeaderToggles'
import { useLoad } from '../../hooks/useLoad'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import { linkFor, share } from '../../utils/share'
import type { MediaItem, Track } from '../../types'

/** Меню долгого тапа по альбому, плейлисту или артисту */
export function MediaMenu({ item, ...menu }: { item: MediaItem } & MenuProps) {
  const nav = useNav()
  const isArtist = item.kind === 'artist'
  // состояние «Save to library» есть только на странице альбома/плейлиста; её же потом откроет тап, так что загрузка не пропадёт
  const col = useLoad(isArtist ? null : `collection:${item.id}`, () => getCollection(item.id, item.kind as 'album' | 'playlist')).data
  const library = col?.library
  const actions = <>
    {library && <SaveToggle library={library} />}
    {(item.pin || col) && <PinToggle id={item.id} target={item.pin ? item : col!} />}
  </>

  // меню открывается сразу, треки берём из уже загруженной страницы или догружаем по выбору действия
  const tracks = async (): Promise<Track[]> => {
    if (isArtist) return (await getArtistRadio(await getArtist(item.id))).items
    return (await collection()).tracks.items
  }
  const collection = async () => col ?? await getCollection(item.id, item.kind as 'album' | 'playlist')
  const playAll = (shuffle: boolean) => async () => {
    menu.onClose()
    try {
      await playCollection(item.id, (await collection()).tracks, shuffle)
    } catch {
      nav.toast(t('Could not load tracks'))
    }
  }
  const run = (fn: (t: Track[]) => void, done?: string) => async () => {
    menu.onClose()
    try {
      const list = await tracks()
      if (list.length) { fn(list); if (done) nav.toast(done) }
    } catch {
      nav.toast(t('Could not load tracks'))
    }
  }

  return (
    <ContextMenu {...menu} header={{ cover: item.thumbnail, title: item.title, subtitle: item.subtitle, round: isArtist, actions }}>
      {isArtist
        ? <MenuItem icon={<Radio />} label={t('Start radio')} onClick={run(t => { setShuffle(false); playList(t) })} />
        : <>
          <MenuItem icon={<StrictPlayIcon playing={false} />} label={t('Play')} onClick={playAll(false)} />
          <MenuItem icon={<Shuffle />} label={t('Shuffle')} onClick={playAll(true)} />
          <MenuItem icon={<ListPlus />} label={t('Play next')} onClick={run(playNext, t('Will play next'))} />
          <MenuItem icon={<ListEnd />} label={t('Add to queue')} onClick={run(addToQueue, t('Added to queue'))} />
        </>}
      <MenuItem icon={<Share2 />} label={t('Share')} onClick={() => { menu.onClose(); share(item.title, linkFor(item.kind, item.id)) }} />
    </ContextMenu>
  )
}
