import { AppHeader } from './AppHeader'
import { DownloadedTracks } from './DownloadsView'
import { MyWaveCard } from './YandexWaveView'
import { Shelf, ShelfSkeleton } from '../molecules/Shelf'
import { PullToRefresh } from '../molecules/PullToRefresh'
import { ErrorState, LoadMore, OfflineState } from '../atoms/Status'
import { useLoad, usePages } from '../../hooks/useLoad'
import { useOnline } from '../../hooks/useOnline'
import { useSavedAccount } from '../../api/music'
import { getHome, useMode } from '../../api/source'
import { useDownloads } from '../../api/offline'
import { useNav } from '../../nav'
import { t } from '../../i18n'

/** Первая загрузка: Listen again и Quick picks у главной всегда первыми, их форму и показываем.
 *  Надстрочник Listen again у YouTube — имя аккаунта, берём сохранённое */
function HomeSkeleton({ loggedIn }: { loggedIn: boolean }) {
  const account = useSavedAccount()
  return (
    <>
      <ShelfSkeleton layout="grid" title={t('Listen again')} strapline={loggedIn ? account?.name : undefined} more />
      <ShelfSkeleton layout="rows" title={t('Quick picks')} />
    </>
  )
}

export function HomeView({ loggedIn, onAccount }: { loggedIn: boolean; onAccount: () => void }) {
  const nav = useNav()
  const online = useOnline()
  const hasDownloads = useDownloads().length > 0
  const mode = useMode()
  const home = useLoad(`home:${mode}`, getHome)
  const { items, hasMore, busy, failed, loadMore } = usePages(home.data)
  if (!online) {
    return (
      <>
        <AppHeader loggedIn={loggedIn} onAccount={onAccount} />
        {hasDownloads
          ? <OfflineState text={t('Your downloads still play without internet.')} action={{ label: t('Open downloads'), onClick: () => nav.push({ type: 'downloads' }) }} />
          : <OfflineState text={t('Connect to the internet to see your feed. Downloaded tracks will play here without it.')} />}
        <DownloadedTracks limit={5} />
      </>
    )
  }
  return (
    <>
      <AppHeader loggedIn={loggedIn} onAccount={onAccount} />
      <PullToRefresh busy={home.loading && !!home.data} onRefresh={home.reload}>
        {mode === 'yandex' && <MyWaveCard />}
        {home.loading && !home.data && <HomeSkeleton loggedIn={loggedIn} />}
        {home.error && <ErrorState message={home.error} onRetry={home.reload} />}
        {items.map((s, i) => <Shelf key={i + s.title} shelf={s} />)}
        {/* порция полок грузится: полка-заглушка вместо спиннера; LoadMore после неё монтируется заново и сразу проверяет, не пора ли дальше */}
        {busy ? <ShelfSkeleton layout="carousel" /> : hasMore && <LoadMore onVisible={loadMore} busy={false} failed={failed} />}
      </PullToRefresh>
    </>
  )
}
