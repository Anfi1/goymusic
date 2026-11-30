import { useEffect, useRef, useState } from 'react'
import { Check, ChevronDown, Search, UserRound } from 'lucide-react'
import logo from '../../assets/logo.svg'
import { useLoad } from '../../hooks/useLoad'
import { getAccount, useSavedAccount } from '../../api/music'
import { useNav } from '../../nav'
import { useMode } from '../../api/source'
import { updateSettings, type Settings } from '../../api/settings'
import { yandexAccount } from '../../api/yandex'
import { YandexIcon } from '../atoms/YandexIcon'
import { ListRow } from '../molecules/ListRow'
import { t } from '../../i18n'
import styles from './AppHeader.module.css'

/** Прячет шапку при прокрутке страницы вниз и возвращает при любой прокрутке вверх, не только у самого верха */
function useHideOnScroll(ref: React.RefObject<HTMLElement | null>) {
  const [hidden, setHidden] = useState(false)
  useEffect(() => {
    const page = ref.current?.closest<HTMLElement>('[data-scroll]')
    if (!page) return
    let last = page.scrollTop
    const onScroll = () => {
      const y = page.scrollTop
      // мелкую дрожь пальца не считаем сменой направления
      if (Math.abs(y - last) < 6) return
      setHidden(y > last && y > ref.current!.offsetHeight)
      last = y
    }
    page.addEventListener('scroll', onScroll, { passive: true })
    return () => page.removeEventListener('scroll', onScroll)
  }, [ref])
  return hidden
}

const SOURCES: { mode: Settings['mode']; label: string }[] = [
  { mode: 'youtube', label: 'YouTube Music' },
  { mode: 'yandex', label: 'Yandex Music' },
]
const SourceIcon = ({ mode, size }: { mode: Settings['mode']; size: number }) =>
  mode === 'yandex' ? <YandexIcon size={size} /> : <img src={logo} alt="" width={size} height={size} />

/** Лого с названием: при входе в Яндекс это кнопка с выпадающим выбором источника (шеврон подсказывает, что она нажимается).
 *  Сброс стеков вкладок делает App по смене режима */
function Brand() {
  const mode = useMode()
  const signedIn = yandexAccount.use(a => !!a.token)
  const [open, setOpen] = useState(false)
  const mark = <><SourceIcon mode={mode} size={30} /><span className={styles.name}>GoyMusic</span></>
  if (!signedIn) return <div className={styles.brand}>{mark}</div>
  const pick = (m: Settings['mode']) => { setOpen(false); if (m !== mode) updateSettings({ mode: m }) }
  return (
    <>
      <button className={styles.brand} aria-label={t('Source')} aria-expanded={open} onClick={() => setOpen(o => !o)}>
        {mark}
        <ChevronDown size={18} className={`${styles.chevron} ${open ? styles.chevronOpen : ''}`} />
      </button>
      {open && <>
        <div className={styles.scrim} onClick={() => setOpen(false)} />
        <div className={styles.sources} role="menu">
          {SOURCES.map(s => (
            <button key={s.mode} role="menuitemradio" aria-checked={s.mode === mode} onClick={() => pick(s.mode)}>
              <SourceIcon mode={s.mode} size={24} />
              <span>{s.label}</span>
              {s.mode === mode && <Check size={18} />}
            </button>
          ))}
        </div>
      </>}
    </>
  )
}

/** Шапка корневых вкладок: лого, поиск и аватар аккаунта */
export function AppHeader({ loggedIn, onAccount, actions }: { loggedIn: boolean; onAccount: () => void; actions?: React.ReactNode }) {
  const nav = useNav()
  // запрос только обновляет сохранённый аккаунт, показываем сохранённый: он есть и без сети
  useLoad(loggedIn ? 'account' : null, getAccount)
  const account = useSavedAccount()
  const mode = useMode()
  const yandexLogin = yandexAccount.use(a => a.login)
  const ref = useRef<HTMLElement>(null)
  const hidden = useHideOnScroll(ref)
  return (
    <header ref={ref} className={`${styles.header} ${hidden ? styles.hidden : ''} top-bar-bg`}>
      <Brand />
      <span className={styles.spacer} />
      {actions}
      <button className={styles.icon} aria-label={t('Search')} onClick={() => nav.push({ type: 'search' })}>
        <Search size={24} />
      </button>
      <button className={styles.avatar} aria-label={t('Account')} onClick={onAccount}>
        {/* у Яндекса нет аватара: инициал логина, а без логина логотип */}
        {mode === 'yandex' ? (yandexLogin ? <span className={styles.initial}>{yandexLogin.charAt(0)}</span> : <YandexIcon size={34} />)
          : !loggedIn || !account ? <UserRound size={20} />
          : account.avatar ? <img src={account.avatar} alt="" referrerPolicy="no-referrer" />
          : <span className={styles.initial}>{account.name.charAt(0)}</span>}
      </button>
    </header>
  )
}

/** Шапка шторки аккаунта текущего режима: аватар и имя из сохранённого аккаунта YouTube или логин Яндекса */
export function AccountCard() {
  const account = useSavedAccount()
  const mode = useMode()
  const yandexLogin = yandexAccount.use(a => a.login)
  if (mode === 'yandex') return <ListRow cover={<YandexIcon size={40} />} title={yandexLogin} subtitle={t('Yandex Music account')} onClick={() => {}} />
  if (!account) return null
  return <ListRow cover={account.avatar} round title={account.name} subtitle={t('YouTube Music account')} onClick={() => {}} />
}
