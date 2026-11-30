import { useEffect, useRef } from 'react'
import { Loader2, WifiOff } from 'lucide-react'
import { useOnline } from '../../hooks/useOnline'
import { t } from '../../i18n'
import styles from './Status.module.css'

export function Spinner({ size = 28 }: { size?: number }) {
  return <div className={styles.center}><Loader2 size={size} className={styles.spin} /></div>
}

/** Без сети вместо сырой ошибки короткая заглушка: страница догрузится сама, когда сеть вернётся */
export function ErrorState({ message, onRetry }: { message: string; onRetry?: () => void }) {
  const online = useOnline()
  if (!online) return <OfflineState text={t("This will load when you're back online.")} />
  return (
    <div className={styles.center}>
      <p className={styles.error}>{message}</p>
      {onRetry && <button className={styles.retry} onClick={onRetry}>{t('Retry')}</button>}
    </div>
  )
}

export function OfflineState({ text, action }: { text: string; action?: { label: string; onClick: () => void } }) {
  return (
    <div className={styles.center}>
      <WifiOff size={32} className={styles.offlineIcon} />
      <p className={styles.offlineTitle}>{t("You're offline")}</p>
      <p className={styles.empty}>{text}</p>
      {action && <button className={styles.primary} onClick={action.onClick}>{action.label}</button>}
    </div>
  )
}

export function EmptyState({ children }: { children: React.ReactNode }) {
  return <div className={styles.center}><p className={styles.empty}>{children}</p></div>
}

/** Невидимый маркер в конце списка: грузим дальше заранее, примерно за два экрана до конца */
export function LoadMore({ onVisible, busy, failed }: { onVisible: () => void; busy: boolean; failed?: boolean }) {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const el = ref.current
    // после ошибки сами не повторяем, иначе маркер в зоне видимости крутит запросы без конца
    if (!el || failed) return
    // root должен быть контейнером прокрутки: отступ считается от него, а не от окна
    const io = new IntersectionObserver(([e]) => e.isIntersecting && onVisible(), {
      root: el.closest('[data-scroll]'),
      rootMargin: '0px 0px 1500px 0px',
    })
    io.observe(el)
    return () => io.disconnect()
  }, [onVisible, busy, failed])
  if (failed) return <div className={styles.center}><button className={styles.retry} onClick={onVisible}>{t('Retry')}</button></div>
  return <div ref={ref}>{busy && <Spinner size={22} />}</div>
}
