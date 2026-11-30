import { X } from 'lucide-react'
import { dismissUpdate, installUpdate, resumePendingInstall, useUpdater } from '../../api/updater'
import { t } from '../../i18n'
import styles from './UpdateBanner.module.css'

/** Плашка над мини-плеером: уведомление о новой версии Android и прогресс скачивания */
export function UpdateBanner() {
  const { status, update, progress, dismissedVersion } = useUpdater()

  if (!update) return null
  if (status === 'available' && dismissedVersion === update.version) return null
  if (status === 'needs-permission' && dismissedVersion === update.version) return null
  if (status !== 'available' && status !== 'downloading' && status !== 'needs-permission') return null

  const label = status === 'downloading'
    ? t('Downloading update: {percent}%', { percent: progress })
    : t('Update available: v{version}', { version: update.version })

  return (
    <div className={styles.card}>
      <div className={styles.row}>
        <div className={styles.text}>
          <div className={styles.title}>{label}</div>
          {status === 'needs-permission' && (
            <div className={styles.subtitle}>{t('Allow app installs in Settings, then tap Install')}</div>
          )}
        </div>
        {status === 'available' && (
          <button className={styles.action} onClick={installUpdate}>{t('Update')}</button>
        )}
        {status === 'needs-permission' && (
          <button className={styles.action} onClick={() => resumePendingInstall(true)}>{t('Install')}</button>
        )}
        {status !== 'downloading' && (
          <button className={styles.btn} aria-label={t('Close')} onClick={dismissUpdate}><X size={20} /></button>
        )}
      </div>
      {status === 'downloading' && (
        <div className={styles.track}>
          <div className={styles.fill} style={{ transform: `scaleX(${Math.max(0, Math.min(1, progress / 100))})` }} />
        </div>
      )}
    </div>
  )
}
