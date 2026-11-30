import { useState } from 'react'
import { KeyRound } from 'lucide-react'
import { PageHeader } from '../molecules/PageHeader'
import { YandexLogin } from '../molecules/YandexLogin'
import { settings, updateSettings } from '../../api/settings'
import { checkForUpdates, installUpdate, resumePendingInstall, useUpdater } from '../../api/updater'
import { signOutYandex, yandexAccount } from '../../api/yandex'
import { scAccountName } from '../../api/soundcloud'
import { t, type Lang } from '../../i18n'
import styles from './SettingsView.module.css'

const LANGS: [Lang, string][] = [['en', 'English'], ['ru', 'Русский']]

function SwitchRow({ title, subtitle, on, onChange }: { title: string; subtitle: string; on: boolean; onChange: (on: boolean) => void }) {
  return (
    <label className={styles.row}>
      <div className={styles.text}>
        <div className={styles.title}>{title}</div>
        <div className={styles.subtitle}>{subtitle}</div>
      </div>
      <input type="checkbox" role="switch" className={styles.switch} checked={on} onChange={e => onChange(e.target.checked)} />
    </label>
  )
}

/** oauth_token SoundCloud: вставить, проверить через /me, удалить */
function ScToken() {
  const { scToken, scUser } = settings.use(s => s)
  const [input, setInput] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  const connect = async (e: React.FormEvent) => {
    e.preventDefault()
    const token = input.trim()
    if (!token || busy) return
    setBusy(true)
    setError('')
    try {
      updateSettings({ scToken: token, scUser: await scAccountName(token) })
      setInput('')
    } catch {
      setError(t('SoundCloud did not accept this token'))
    } finally {
      setBusy(false)
    }
  }

  if (scToken) return (
    <div className={styles.row}>
      <div className={styles.text}>
        <div className={styles.title}>{scUser || t('SoundCloud account')}</div>
        <div className={styles.subtitle}>{t('Connected with a token')}</div>
      </div>
      <button className={styles.button} onClick={() => updateSettings({ scToken: '', scUser: '' })}>{t('Remove')}</button>
    </div>
  )
  return (
    <form className={styles.tokenRow} onSubmit={connect}>
      <div className={styles.title}>{t('Account token')}</div>
      <div className={styles.field}>
        <KeyRound size={18} />
        <input
          type="password"
          value={input}
          onChange={e => { setInput(e.target.value); setError('') }}
          placeholder={t('Paste oauth_token')}
          autoComplete="off"
          enterKeyHint="done"
        />
        <button className={styles.button} disabled={!input.trim() || busy}>{busy ? t('Checking') : t('Connect')}</button>
      </div>
      {error && <div className={styles.error}>{error}</div>}
    </form>
  )
}

function YandexAccount() {
  const { token, login } = yandexAccount.use(a => a)
  if (!token) return <div className={styles.tokenRow}><YandexLogin /></div>
  return (
    <div className={styles.row}>
      <div className={styles.text}>
        <div className={styles.title}>{login || t('Yandex Music account')}</div>
        <div className={styles.subtitle}>{t('Signed in')}</div>
      </div>
      <button className={styles.button} onClick={signOutYandex}>{t('Sign out')}</button>
    </div>
  )
}

function UpdatesSection() {
  const { status, currentVersion, update, progress, error } = useUpdater()

  let subtitle = t('App version v{version}', { version: currentVersion })
  if (status === 'checking') subtitle = t('Checking for updates...')
  else if (status === 'up-to-date') subtitle = t('You have the latest version')
  else if (status === 'available' && update) subtitle = t('Update available: v{version}', { version: update.version })
  else if (status === 'downloading') subtitle = t('Downloading update: {percent}%', { percent: progress })
  else if (status === 'needs-permission') subtitle = t('Allow app installs in Settings, then tap Install')
  else if (status === 'error') subtitle = t('Update check failed: {error}', { error: error ?? '' })

  return (
    <>
      <h2 className={styles.section}>{t('Updates')}</h2>
      <div className={styles.group}>
        <div className={styles.row}>
          <div className={styles.text}>
            <div className={styles.title}>{`GoyMusic v${currentVersion}`}</div>
            <div className={styles.subtitle}>{subtitle}</div>
          </div>
          {status === 'available' ? (
            <button className={styles.button} onClick={installUpdate}>{t('Update')}</button>
          ) : status === 'needs-permission' ? (
            <button className={styles.button} onClick={() => resumePendingInstall(true)}>{t('Install')}</button>
          ) : status === 'downloading' ? (
            <button className={styles.button} disabled>{`${progress}%`}</button>
          ) : (
            <button className={styles.button} disabled={status === 'checking'} onClick={() => checkForUpdates()}>
              {status === 'checking' ? t('Checking') : t('Check for updates')}
            </button>
          )}
        </div>
      </div>
    </>
  )
}

export function SettingsView() {
  const s = settings.use(v => v)
  return (
    <>
      <PageHeader back title={t('Settings')} />
      <h2 className={styles.section}>{t('Language')}</h2>
      <div className={styles.group}>
        <div className={styles.row}>
          <div className={styles.text}><div className={styles.title}>{t('Interface language')}</div></div>
          <div className={styles.segment}>
            {/* названия языков не переводятся: свой язык узнают на любом интерфейсе */}
            {LANGS.map(([id, name]) => (
              <button key={id} className={s.lang === id ? styles.segmentOn : ''} onClick={() => updateSettings({ lang: id })}>{name}</button>
            ))}
          </div>
        </div>
      </div>
      <h2 className={styles.section}>{t('Playback')}</h2>
      <div className={styles.group}>
        <SwitchRow
          title={t('Smooth transitions')}
          subtitle={t('Fade out the end of a track and fade in the next one')}
          on={s.crossfade}
          onChange={crossfade => updateSettings({ crossfade })}
        />
        <SwitchRow
          title={t('Volume normalization')}
          subtitle={t('Level out the difference between quiet and loud tracks')}
          on={s.normalize}
          onChange={normalize => updateSettings({ normalize })}
        />
      </div>
      <h2 className={styles.section}>Yandex Music</h2>
      <div className={styles.group}><YandexAccount /></div>
      <h2 className={styles.section}>SoundCloud</h2>
      <div className={styles.group}>
        <SwitchRow
          title="SoundCloud"
          subtitle={t("Search SoundCloud when overriding a track's audio source")}
          on={s.soundcloud}
          onChange={soundcloud => updateSettings({ soundcloud })}
        />
        <ScToken />
      </div>
      <p className={styles.note}>
        {t('Without SoundCloud Go+ many tracks are 30 second previews. With a Go+ account token they play in full. The token is the oauth_token cookie of soundcloud.com.')}
      </p>
      <UpdatesSection />
    </>
  )
}
