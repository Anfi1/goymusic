import { AppHeader } from './AppHeader'
import { MoodButtons, Sections } from './BrowseView'
import { ErrorState, Spinner } from '../atoms/Status'
import { useLoad } from '../../hooks/useLoad'
import { getExplore, useMode } from '../../api/source'

export function ExploreView({ loggedIn, onAccount }: { loggedIn: boolean; onAccount: () => void }) {
  const explore = useLoad(`explore:${useMode()}`, getExplore)
  return (
    <>
      <AppHeader loggedIn={loggedIn} onAccount={onAccount} />
      {explore.loading && <Spinner />}
      {explore.error && <ErrorState message={explore.error} onRetry={explore.reload} />}
      {explore.data && <>
        <MoodButtons moods={explore.data.buttons} layout="chips" />
        <Sections sections={explore.data.sections} />
      </>}
    </>
  )
}
