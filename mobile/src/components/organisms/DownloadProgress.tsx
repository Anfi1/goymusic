import { ChevronDown, X } from 'lucide-react'
import { cancelBatch, collapseBatch, dismissBatch, useBatch } from '../../api/offline'
import { t } from '../../i18n'
import styles from './DownloadProgress.module.css'

/** Плашка над мини-плеером: общий прогресс скачивания альбома или плейлиста */
export function DownloadProgress() {
  const b = useBatch()
  if (!b || (b.collapsed && !b.finished)) return null
  const label = b.finished
    ? t('Downloaded {done} of {total}', { done: b.done - b.failed, total: b.total }) + (b.failed ? `, ${t('{n} failed', { n: b.failed })}` : '')
    : t('Downloading {title}', { title: b.title })
  return (
    <div className={styles.card}>
      <div className={styles.row}>
        <div className={styles.label}>{label}</div>
        {/* счётчик отдельно от названия: длинное название обрезается многоточием, а «3 из 10» должно оставаться видно */}
        {!b.finished && <span className={styles.count}>{t('{done} of {total}', { done: b.done, total: b.total })}</span>}
        {b.finished
          ? <button className={styles.btn} aria-label={t('Close')} onClick={dismissBatch}><X size={20} /></button>
          : <>
            <button className={styles.btn} aria-label={t('Hide')} onClick={() => collapseBatch(true)}><ChevronDown size={20} /></button>
            <button className={styles.btn} aria-label={t('Cancel download')} onClick={cancelBatch}><X size={20} /></button>
          </>}
      </div>
      <div className={styles.track}><div className={styles.fill} style={{ width: `${b.total ? (b.done / b.total) * 100 : 0}%` }} /></div>
    </div>
  )
}
