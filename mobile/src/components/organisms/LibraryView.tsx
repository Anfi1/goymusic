import { Download, History, Import, Replace } from 'lucide-react'
import { AppHeader } from './AppHeader'
import { ListRow, MediaRow } from '../molecules/ListRow'
import { HeaderButton } from '../molecules/PageHeader'
import { ErrorState, LoadMore, Spinner } from '../atoms/Status'
import { useLoad, usePages } from '../../hooks/useLoad'
import { getLibrary, useMode } from '../../api/source'
import { useDownloads } from '../../api/offline'
import { useOverrides } from '../../api/overrides'
import { fmtSize } from '../../utils/format'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import styles from './LibraryView.module.css'

const count = (n: number) => t('{n} tracks', { n })

export function LibraryView({ loggedIn, onAccount }: { loggedIn: boolean; onAccount: () => void }) {
  const nav = useNav()
  const mode = useMode()
  // в режиме Яндекса библиотека своя и без входа в Google
  const lib = useLoad(loggedIn || mode === 'yandex' ? `library:${mode}` : null, getLibrary)
  const { items, hasMore, busy, failed, loadMore } = usePages(lib.data)
  const downloads = useDownloads()
  const overrides = useOverrides()
  const size = downloads.reduce((sum, d) => sum + d.size, 0)
  return (
    <>
      <AppHeader
        loggedIn={loggedIn}
        onAccount={onAccount}
        actions={
          <HeaderButton label={t('History')} onClick={() => nav.push({ type: 'history' })}><History size={24} /></HeaderButton>
        }
      />
      <h1 className={styles.title}>{t('Library')}</h1>
      <ListRow
        cover={<Download size={22} />}
        title={t('Downloads')}
        subtitle={downloads.length ? `${count(downloads.length)}, ${fmtSize(size)}` : t('Local files for offline listening')}
        onClick={() => nav.push({ type: 'downloads' })}
      />
      <ListRow
        cover={<Replace size={22} />}
        title={t('Overridden')}
        subtitle={overrides.length ? count(overrides.length) : t('Tracks with a replaced audio source')}
        onClick={() => nav.push({ type: 'overrides' })}
      />
      {loggedIn && (
        <ListRow
          cover={<Import size={22} />}
          title={t('Import music')}
          subtitle={t('Spotify playlists and Yandex Music likes')}
          onClick={() => nav.push({ type: 'spotify-import' })}
        />
      )}
      {!loggedIn && mode === 'youtube' && <p className={styles.hint}>{t('Sign in to see your playlists and liked music.')}</p>}
      {lib.loading && <Spinner />}
      {lib.error && <ErrorState message={lib.error} onRetry={lib.reload} />}
      {items.map(item => <MediaRow key={item.kind + item.id} item={item} />)}
      {hasMore && <LoadMore onVisible={loadMore} busy={busy} failed={failed} />}
    </>
  )
}
