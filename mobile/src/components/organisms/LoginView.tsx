import { useState } from 'react'
import { Music2 } from 'lucide-react'
import { BottomSheet } from '../molecules/BottomSheet'
import { YandexLogin } from '../molecules/YandexLogin'
import { t } from '../../i18n'
import styles from './LoginView.module.css'

export function LoginView({ onLogin, onGuest, onYandex }: { onLogin: () => Promise<boolean>; onGuest: () => void; onYandex: () => void }) {
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  const [yandexOpen, setYandexOpen] = useState(false)

  const login = async () => {
    setBusy(true)
    setFailed(false)
    const ok = await onLogin().catch(() => false)
    setBusy(false)
    setFailed(!ok)
  }

  return (
    <div className={styles.screen}>
      <div className={styles.logo}><Music2 size={44} /></div>
      <h1 className={styles.title}>GoyMusic</h1>
      <p className={styles.text}>{t('Sign in with your Google account to get your library, likes and recommendations from YouTube Music.')}</p>
      <button className={styles.primary} onClick={login} disabled={busy}>
        {busy ? t('Waiting for Google') : t('Sign in with Google')}
      </button>
      <button className={styles.alt} onClick={() => setYandexOpen(true)}>{t('Sign in with Yandex')}</button>
      {failed && <p className={styles.error}>{t('Sign-in was not completed. Try again.')}</p>}
      <button className={styles.secondary} onClick={onGuest}>{t('Continue without account')}</button>
      {yandexOpen && (
        <BottomSheet onClose={() => setYandexOpen(false)}>
          <div className={styles.sheet}><YandexLogin onDone={onYandex} /></div>
        </BottomSheet>
      )}
    </div>
  )
}
