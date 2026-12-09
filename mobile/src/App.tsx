import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { App as CapApp } from '@capacitor/app'
import { LogIn, LogOut, Settings } from 'lucide-react'
import { AuthBridge } from './api/auth'
import { adoptLastPlayed, onToast, usePlayer } from './api/player'
import { listenDeepLinks } from './api/deeplink'
import { applyTrackColors } from './utils/trackColors'
import { getYT } from './api/yt'
import { forgetAccount } from './api/music'
import { clearYouTubeLiked, invalidateYouTubeLiked, useMode } from './api/source'
import { resolveAutoMode, type AuthState } from './api/sourceMode'
import { settings, updateSettings } from './api/settings'
import { signOutYandex, yandexAccount } from './api/yandex'
import { NavContext, type Nav } from './nav'
import { TabBar, type Tab } from './components/organisms/TabBar'
import { MiniPlayer } from './components/organisms/MiniPlayer'
import { NowPlaying } from './components/organisms/NowPlaying'
import { TrackMenu } from './components/organisms/TrackMenu'
import { MediaMenu } from './components/organisms/MediaMenu'
import { LoginView } from './components/organisms/LoginView'
import { HomeView } from './components/organisms/HomeView'
import { WaveView } from './components/organisms/WaveView'
import { YandexWaveView } from './components/organisms/YandexWaveView'
import { SearchView } from './components/organisms/SearchView'
import { LibraryView } from './components/organisms/LibraryView'
import { HistoryView } from './components/organisms/HistoryView'
import { ExploreView } from './components/organisms/ExploreView'
import { BrowseView } from './components/organisms/BrowseView'
import { DownloadsView } from './components/organisms/DownloadsView'
import { DownloadProgress } from './components/organisms/DownloadProgress'
import { UpdateBanner } from './components/molecules/UpdateBanner'
import { checkForUpdates } from './api/updater'
import { initSoundCloudSession } from './api/soundcloud'
import { OverridesView } from './components/organisms/OverridesView'
import { SpotifyImportView } from './components/organisms/SpotifyImportView'
import { SettingsView } from './components/organisms/SettingsView'
import { CollectionView } from './components/organisms/CollectionView'
import { ArtistView } from './components/organisms/ArtistView'
import { BottomSheet, SheetAction } from './components/molecules/BottomSheet'
import { YandexLogin } from './components/molecules/YandexLogin'
import { AccountCard } from './components/organisms/AppHeader'
import { t } from './i18n'
import { Spinner } from './components/atoms/Status'
import { Toast } from './components/atoms/Toast'
import { useVerticalDrag } from './hooks/gestures'
import { PageHiddenContext } from './hooks/pageVisibility'
import type { MediaItem, Track, View } from './types'
import styles from './App.module.css'

type Auth = AuthState
const GUEST = 'gm-guest'
/** вход только в Яндекс: приложение открывается сразу в его режиме */
const enterYandex = () => updateSettings({ mode: 'yandex' })

type Menu<T> = T & { open: boolean }
/** закрытие в два шага: open=false запускает анимацию, по её концу меню снимается */
const shut = <T,>(m: Menu<T> | null) => m && { ...m, open: false }

const ROOT: Record<Tab, View> = { home: { type: 'home' }, wave: { type: 'wave' }, explore: { type: 'explore' }, library: { type: 'library' } }
const ROOT_STACKS: Record<Tab, View[]> = { home: [ROOT.home], wave: [ROOT.wave], explore: [ROOT.explore], library: [ROOT.library] }

/** Красит фон приложения в цвета текущего трека; отдельный компонент, чтобы App не перерисовывался от плеера */
function TrackTheme() {
  const { queue, index } = usePlayer()
  const thumb = queue[index]?.thumbnail
  useEffect(() => { if (thumb) applyTrackColors(thumb) }, [thumb])
  return null
}

const SETTLE_MS = 250

const StackView = memo(function StackView({
  view,
  mode,
  loggedIn,
  onAccount,
}: {
  view: View
  mode: 'youtube' | 'yandex'
  loggedIn: boolean
  onAccount: () => void
}) {
  switch (view.type) {
    case 'home': return <HomeView loggedIn={loggedIn} onAccount={onAccount} />
    case 'wave': return mode === 'yandex' ? <YandexWaveView loggedIn={loggedIn} onAccount={onAccount} /> : <WaveView loggedIn={loggedIn} onAccount={onAccount} />
    case 'search': return <SearchView />
    case 'library': return <LibraryView loggedIn={loggedIn} onAccount={onAccount} />
    case 'history': return <HistoryView />
    case 'collection': return <CollectionView id={view.id} kind={view.kind} />
    case 'artist': return <ArtistView id={view.id} />
    case 'explore': return <ExploreView loggedIn={loggedIn} onAccount={onAccount} />
    case 'browse': return <BrowseView browseId={view.browseId} params={view.params} title={view.title} />
    case 'downloads': return <DownloadsView />
    case 'overrides': return <OverridesView />
    case 'spotify-import': return <SpotifyImportView />
    case 'settings': return <SettingsView />
  }
})

/** Страница стека. Вложенную, прокрученную к самому верху, можно смахнуть вниз: она уезжает и открывает предыдущую.
 *  Начатый жест кончается только уходом или возвратом на место, как сворачивание плеера */
const StackPage = memo(function StackPage({
  pushed,
  hidden,
  onBack,
  view,
  mode,
  loggedIn,
  onAccount,
}: {
  pushed: boolean
  hidden: boolean
  onBack: () => void
  view: View
  mode: 'youtube' | 'yandex'
  loggedIn: boolean
  onAccount: () => void
}) {
  const ref = useRef<HTMLDivElement>(null)
  // armed: коснулись у самого верха; pulling: страница едет за пальцем; settling: доигрывает уход или возврат
  const state = useRef<'idle' | 'armed' | 'pulling' | 'settling'>('idle')
  const closing = useRef(false)
  const settleTimer = useRef<ReturnType<typeof setTimeout>>(undefined)

  useEffect(() => () => clearTimeout(settleTimer.current), [])

  const follow = (el: HTMLElement, dy: number) => {
    const p = Math.min(1, dy / el.clientHeight)
    el.style.transform = `translateY(${dy}px) scale(${1 - p * 0.1})`
    el.style.opacity = String(1 - p * 0.5)
  }

  const resetStyles = (el: HTMLElement) => {
    el.style.cssText = ''
    el.classList.remove('top-bar-bg')
    const below = el.previousElementSibling as HTMLElement | null
    if (below) below.hidden = true
  }

  const settle = (close: boolean) => {
    const el = ref.current!
    clearTimeout(settleTimer.current)
    closing.current = close
    state.current = 'settling'
    el.style.transition = `transform ${SETTLE_MS}ms cubic-bezier(0.2, 0.8, 0.2, 1), opacity ${SETTLE_MS}ms ease`
    if (close) {
      follow(el, el.clientHeight)
      el.style.opacity = '0'
    } else {
      el.style.transform = ''
      el.style.opacity = ''
    }
    settleTimer.current = setTimeout(() => {
      closing.current = false
      // страницу уже сняли аппаратной «назад»: сверху теперь предыдущая, прятать её нельзя
      if (!el.isConnected) return
      // за это время могли переключить вкладку: «назад» тогда закрыл бы страницу чужого стека
      if (close && !el.hidden) return onBack()
      resetStyles(el)
      state.current = 'idle'
    }, SETTLE_MS)
  }

  const drag = useVerticalDrag({
    owns: dy => {
      if (state.current === 'armed' && dy <= 0) state.current = 'idle'
      return state.current === 'armed' || state.current === 'pulling'
    },
    onMove: dy => {
      const el = ref.current!
      if (state.current === 'armed') {
        // первым пошел вверх: это прокрутка, до конца касания страницу не трогаем
        if (dy <= 0) {
          state.current = 'idle'
          return
        }
        state.current = 'pulling'
        // обратный ход пальца двигает страницу, а не прокручивает ее
        el.style.overflowY = 'hidden'
        el.style.transition = 'none'
        // страницы прозрачные: без своей подложки сквозь нее видно открывающуюся предыдущую
        el.classList.add('top-bar-bg')
        ;(el.previousElementSibling as HTMLElement).hidden = false
      }
      if (state.current === 'pulling') follow(el, Math.max(0, dy))
    },
    // пороги как у сворачивания плеера: рывок вверх перед отпусканием значит «передумал»
    onEnd: (dy, v) => {
      if (state.current === 'pulling') settle(v > 0.5 || (dy > 120 && v > -0.3))
      else if (state.current === 'armed') state.current = 'idle'
    },
    // жест перехватила система (шторка, навигация): страница возвращается на место
    onCancel: () => {
      if (state.current === 'pulling') settle(false)
      else if (state.current === 'armed') state.current = 'idle'
    },
  })
  const setRef = useCallback((el: HTMLDivElement | null) => {
    ref.current = el
    return drag.ref?.(el)
  }, [drag.ref])

  return (
    <div
      className={`${styles.page} ${pushed ? styles.pushed : ''}`}
      hidden={hidden}
      data-scroll
      {...drag}
      ref={setRef}
      onTouchStart={e => {
        const el = ref.current!
        if (e.touches.length <= 1) {
          if (state.current === 'settling' && closing.current) return
          if (state.current === 'settling' || state.current === 'pulling') {
            clearTimeout(settleTimer.current)
            resetStyles(el)
            state.current = 'idle'
          }
          // шторки из портала всплывают сюда по дереву React: их жесты страницу не тянут
          if (state.current === 'idle' || state.current === 'armed') {
            state.current = pushed && el.scrollTop < 1 && el.contains(e.target as Node) ? 'armed' : 'idle'
          }
        }
        drag.onTouchStart(e)
      }}
    >
      <PageHiddenContext.Provider value={hidden}>
        <StackView view={view} mode={mode} loggedIn={loggedIn} onAccount={onAccount} />
      </PageHiddenContext.Provider>
    </div>
  )
})

export default function App() {
  const [auth, setAuth] = useState<Auth>('loading')
  const [tab, setTab] = useState<Tab>('home')
  const [stacks, setStacks] = useState<Record<Tab, View[]>>(ROOT_STACKS)
  // смена источника возвращает каждую вкладку к корню; сброс в рендере, а не в эффекте, чтобы старые страницы не успели запросить данные
  const mode = useMode()
  const [seenMode, setSeenMode] = useState(mode)
  if (mode !== seenMode) { setSeenMode(mode); setStacks(ROOT_STACKS) }
  const [playerOpen, setPlayerOpen] = useState(false)
  const playerBack = useRef<(() => boolean) | null>(null)
  const [trackMenu, setTrackMenu] = useState<Menu<{ track: Track; queueIndex?: number; item?: MediaItem; artists?: boolean; fromPlayer?: boolean }> | null>(null)
  const [mediaMenu, setMediaMenu] = useState<Menu<{ item: MediaItem }> | null>(null)
  const [accountOpen, setAccountOpen] = useState(false)
  const [yandexLoginOpen, setYandexLoginOpen] = useState(false)
  const hasYandex = yandexAccount.use(a => !!a.token)
  const prevAuthRef = useRef<Auth>(auth)
  const prevHasYandexRef = useRef(hasYandex)
  const autoMode = resolveAutoMode({
    auth,
    prevAuth: prevAuthRef.current,
    hasYandex,
    prevHasYandex: prevHasYandexRef.current,
    mode,
  })
  const [toast, setToast] = useState<string | null>(null)
  const toastTimer = useRef<ReturnType<typeof setTimeout>>(undefined)

  useEffect(() => {
    AuthBridge.importCookieFile()
      .catch(() => AuthBridge.getCookies())
      .then(r => {
        getYT(r.cookies)
        setAuth(r.loggedIn ? 'in' : localStorage.getItem(GUEST) ? 'guest' : 'out')
        if (r.loggedIn) invalidateYouTubeLiked()
        else clearYouTubeLiked()
      })
  }, [])

  // Автопереключение источника: при потере токена Яндекса возвращаемся на YouTube и чистим радио,
  // а при входе в Яндекс без Google сразу переходим в режим Яндекса (LoginView, шторка аккаунта, настройки)
  useEffect(() => {
    prevAuthRef.current = auth
    prevHasYandexRef.current = hasYandex
    if (!hasYandex) {
      const { mode: curMode, radioSources } = settings.get()
      if (curMode === 'yandex' || radioSources.includes('yandex')) {
        updateSettings({ mode: 'youtube', radioSources: radioSources.filter(s => s !== 'yandex') })
      }
      return
    }
    if (autoMode && autoMode !== mode) {
      updateSettings({ mode: autoMode })
      setYandexLoginOpen(false)
    }
  }, [auth, hasYandex, autoMode, mode])

  // последний трек аккаунта мог играть в другом приложении: сверяемся на старте и при каждом возврате в приложение.
  // Не visibilitychange: им патч media-session будит замороженную страницу на каждую кнопку шторки
  useEffect(() => {
    if (auth !== 'in') return
    adoptLastPlayed()
    const sub = CapApp.addListener('resume', adoptLastPlayed)
    return () => { sub.then(s => s.remove()) }
  }, [auth])

  const login = async () => {
    const r = await AuthBridge.loginWithGoogle()
    if (!r.loggedIn) return false
    localStorage.removeItem(GUEST)
    // закэшированные страницы гостевые, проще начать с чистого листа
    location.reload()
    return true
  }

  const logout = async () => {
    await AuthBridge.logout()
    forgetAccount()
    location.reload()
  }

  const closeYandexLogin = useCallback(() => setYandexLoginOpen(false), [])

  const tabRef = useRef(tab)
  tabRef.current = tab

  const nav = useMemo<Nav>(() => ({
    push: view => {
      setPlayerOpen(false)
      setStacks(s => ({ ...s, [tabRef.current]: [...s[tabRef.current], view] }))
    },
    back: () => setStacks(s => ({ ...s, [tabRef.current]: s[tabRef.current].length > 1 ? s[tabRef.current].slice(0, -1) : s[tabRef.current] })),
    openPlayer: () => setPlayerOpen(true),
    openTrackMenu: (track, opts) => setTrackMenu({ track, ...opts, open: true }),
    openMediaMenu: item => setMediaMenu({ item, open: true }),
    toast: message => {
      clearTimeout(toastTimer.current)
      setToast(message)
      toastTimer.current = setTimeout(() => setToast(null), 2200)
    },
  }), [])

  // сообщения плеера (sleep-таймер) приходят каналом onToast: nav.ts импортирует player.ts,
  // поэтому обратная ссылка NavContext создала бы цикл, и подписка живёт здесь
  useEffect(() => onToast(nav.toast), [nav])
  useEffect(() => listenDeepLinks(nav), [nav])
  useEffect(() => initSoundCloudSession(nav.toast), [nav])
  // тихая проверка обновлений Android через 5 секунд после старта
  useEffect(() => {
    const timer = setTimeout(() => { void checkForUpdates({ silent: true }) }, 5000)
    return () => clearTimeout(timer)
  }, [])

  const selectTab = (t: Tab) => {
    // повторный тап по вкладке возвращает к её корню
    if (t === tab) setStacks(s => ({ ...s, [t]: [ROOT[t]] }))
    setTab(t)
  }

  // аппаратная «назад»: закрыть верхний слой, потом стек, потом свернуть (музыка играет дальше)
  const onBack = useCallback(() => {
    if (trackMenu?.open) return setTrackMenu(shut)
    if (mediaMenu?.open) return setMediaMenu(shut)
    if (yandexLoginOpen) return setYandexLoginOpen(false)
    if (accountOpen) return setAccountOpen(false)
    if (playerOpen) return playerBack.current?.() || setPlayerOpen(false)
    if (stacks[tab].length > 1) return nav.back()
    if (tab !== 'home') return setTab('home')
    CapApp.minimizeApp()
  }, [trackMenu, mediaMenu, yandexLoginOpen, accountOpen, playerOpen, stacks, tab, nav])

  useEffect(() => {
    const sub = CapApp.addListener('backButton', onBack)
    return () => { sub.then(s => s.remove()) }
  }, [onBack])

  const openAccount = useCallback(() => setAccountOpen(true), [])

  if (auth === 'loading') return <div className={styles.app}><Spinner /></div>
  // вход в приложение: Google, гость или токен Яндекса; без Google YouTube работает как у гостя (loggedIn = false)
  if (auth === 'out' && !hasYandex) {
    return <LoginView onLogin={login} onGuest={() => { localStorage.setItem(GUEST, '1'); setAuth('guest') }} onYandex={enterYandex} />
  }
  // Ждем переключения режима до монтирования вкладок, чтобы гостевой YouTube не успел дернуть свои запросы
  if (autoMode && autoMode !== mode) return <div className={styles.app}><Spinner /></div>

  const loggedIn = auth === 'in'

  return (
    <NavContext.Provider value={nav}>
      <TrackTheme />
      <div className={styles.app}>
        <main className={styles.content}>
          {(Object.keys(stacks) as Tab[]).map(t => stacks[t].map((v, i) => (
            // все страницы стека остаются смонтированными, чтобы «назад» сохранял прокрутку и состояние
            <StackPage
              key={`${mode}-${t}-${i}-${JSON.stringify(v)}`}
              pushed={i > 0}
              hidden={t !== tab || i !== stacks[t].length - 1}
              onBack={nav.back}
              view={v}
              mode={mode}
              loggedIn={loggedIn}
              onAccount={openAccount}
            />
          )))}
        </main>
        <div className={styles.bottom}>
          <MiniPlayer onOpen={() => setPlayerOpen(true)} />
          <TabBar tab={tab} onSelect={selectTab} />
        </div>
      </div>

      <NowPlaying open={playerOpen} onClose={() => setPlayerOpen(false)} backRef={playerBack} />
      {trackMenu && <TrackMenu {...trackMenu} onClose={() => setTrackMenu(shut)} onExited={() => setTrackMenu(null)} />}
      {mediaMenu && <MediaMenu {...mediaMenu} onClose={() => setMediaMenu(shut)} onExited={() => setMediaMenu(null)} />}
      {accountOpen && (
        <BottomSheet onClose={() => setAccountOpen(false)}>
          {(mode === 'yandex' || loggedIn) && <AccountCard />}
          <SheetAction icon={<Settings size={22} />} label={t('Settings')} onClick={() => { setAccountOpen(false); nav.push({ type: 'settings' }) }} />
          {mode === 'yandex'
            ? <SheetAction icon={<LogOut size={22} />} label={t('Sign out of Yandex Music')} onClick={() => { setAccountOpen(false); signOutYandex() }} />
            : loggedIn && <SheetAction icon={<LogOut size={22} />} label={t('Sign out')} onClick={logout} />}
          {!loggedIn && <SheetAction icon={<LogIn size={22} />} label={t('Sign in with Google')} onClick={() => { setAccountOpen(false); login() }} />}
          {!hasYandex && <SheetAction icon={<LogIn size={22} />} label={t('Sign in with Yandex')} onClick={() => { setAccountOpen(false); setYandexLoginOpen(true) }} />}
        </BottomSheet>
      )}
      {yandexLoginOpen && (
        <BottomSheet onClose={() => setYandexLoginOpen(false)}>
          <div className={styles.sheetBody}><YandexLogin onDone={closeYandexLogin} /></div>
        </BottomSheet>
      )}
      <DownloadProgress />
      <UpdateBanner />
      {toast && <Toast message={toast} />}
    </NavContext.Provider>
  )
}
