import { useEffect, useState } from 'react'
import { Browser } from '@capacitor/browser'
import { KeyRound, Loader2 } from 'lucide-react'
import { pollYandexLogin, signInWithToken, startYandexLogin, type DeviceCode } from '../../api/yandex'
import { t } from '../../i18n'
import hero from '../organisms/CollectionView.module.css'
import styles from './YandexLogin.module.css'

const openPage = (url: string) => Browser.open({ url }).catch(() => {})

/** Вход в Яндекс Музыку: код устройства (пароль вводится на сайте Яндекса) или вставленный токен.
 *  Токен приходит в yandexAccount сам, onDone нужен тем, кому надо отреагировать на вход */
export function YandexLogin({ hint, onDone }: { hint?: string; onDone?: () => void }) {
  const [code, setCode] = useState<DeviceCode | null>(null)
  const [token, setToken] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  // Опрос живёт, пока компонент смонтирован и код не подтверждён
  useEffect(() => {
    if (!code) return
    // опрос, уже ушедший в сеть, после отмены не должен завершить вход
    let cancelled = false
    const timer = setInterval(() => {
      pollYandexLogin(code).then(
        ok => {
          if (!ok) return
          if (!cancelled) setCode(null)
          // Токен уже сохранен внутри pollYandexLogin и мог размонтировать LoginView до этого then: onDone вызываем все равно
          onDone?.()
        },
        e => { if (!cancelled) { setError(e?.message ?? String(e)); setCode(null) } },
      )
    }, code.interval)
    return () => { cancelled = true; clearInterval(timer) }
  }, [code, onDone])

  const start = async () => {
    setBusy(true)
    setError('')
    try {
      const c = await startYandexLogin()
      setCode(c)
      openPage(c.url)
    } catch (e: any) { setError(e?.message ?? String(e)) }
    setBusy(false)
  }

  const submitToken = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!token.trim() || busy) return
    setBusy(true)
    setError('')
    try {
      await signInWithToken(token)
      setToken('')
      onDone?.()
    } catch (err: any) { setError(err?.message ?? String(err)) }
    setBusy(false)
  }

  if (code) return (
    <div className={styles.root}>
      <div className={styles.code} aria-live="polite">{code.userCode}</div>
      <p className={styles.hint}>{t('Enter this code on {url} and allow access. The app will continue by itself.', { url: code.url })}</p>
      <button className={hero.secondary} onClick={() => openPage(code.url)}>{t('Open the page again')}</button>
      <button className={styles.link} onClick={() => setCode(null)}>{t('Cancel')}</button>
      {error && <p className={styles.error}>{error}</p>}
    </div>
  )

  return (
    <div className={styles.root}>
      <p className={styles.hint}>{hint ?? t('Your password is entered on the Yandex site, the app only gets access to the library.')}</p>
      <button className={`${hero.primary} ${styles.btn}`} disabled={busy} onClick={start}>
        {busy ? <Loader2 size={18} className={styles.spin} /> : null} {t('Sign in to Yandex Music')}
      </button>
      <div className={styles.or}>{t('or paste a token')}</div>
      <form className={styles.token} onSubmit={submitToken}>
        <KeyRound size={18} />
        <input
          type="password"
          value={token}
          onChange={e => { setToken(e.target.value); setError('') }}
          placeholder={t('Yandex Music token')}
          autoComplete="off"
          enterKeyHint="done"
        />
        <button className={styles.tokenButton} disabled={!token.trim() || busy}>{t('Sign in')}</button>
      </form>
      {error && <p className={styles.error}>{error}</p>}
    </div>
  )
}
