import { ArrowLeft } from 'lucide-react'
import { useNav } from '../../nav'
import { t } from '../../i18n'
import styles from './PageHeader.module.css'

/** Шапка страницы: «назад» для вложенных, заголовок и действия справа */
export function PageHeader({ title, back, actions, className = '' }: { title?: string; back?: boolean; actions?: React.ReactNode; className?: string }) {
  const nav = useNav()
  return (
    // без заголовка в шапке только кнопки: фон не нужен, контент прокручивается под ней
    <header className={`${styles.header} ${title ? 'top-bar-bg' : styles.bare} ${className}`}>
      {back && (
        <button className={styles.icon} aria-label={t('Back')} onClick={nav.back}>
          <ArrowLeft size={24} />
        </button>
      )}
      <h1 className={`${styles.title} ${back ? styles.small : ''}`}>{title}</h1>
      {actions}
    </header>
  )
}

export function HeaderButton({ label, onClick, children }: { label: string; onClick: () => void; children: React.ReactNode }) {
  return <button className={styles.icon} aria-label={label} onClick={onClick}>{children}</button>
}
