import { Cover } from '../atoms/Cover'
import { BottomSheet } from './BottomSheet'
import styles from './ContextMenu.module.css'

export interface MenuProps {
  open: boolean
  /** начать закрытие: меню доиграет анимацию и вызовет onExited */
  onClose: () => void
  onExited: () => void
}

interface Props extends MenuProps {
  header?: { cover: string; title: string; subtitle?: string; round?: boolean; actions?: React.ReactNode }
  children: React.ReactNode
}

function Header({ cover, title, subtitle, round, actions }: NonNullable<Props['header']>) {
  return (
    <div className={styles.header}>
      <Cover src={cover} size={48} round={round} />
      <div className={styles.headerText}>
        <div className={styles.title}>{title}</div>
        {subtitle && <div className={styles.subtitle}>{subtitle}</div>}
      </div>
      {actions && <div className={styles.actions}>{actions}</div>}
    </div>
  )
}

/** Меню действий нижней шторкой: и у кнопок ⋮, и по долгому нажатию */
export function ContextMenu({ open, onClose, onExited, header, children }: Props) {
  return (
    <BottomSheet open={open} onClose={onClose} onExited={onExited} cover={header?.cover}>
      <div className={styles.inSheet} role="menu">
        {header && <Header {...header} />}
        <div className={styles.body}>{children}</div>
      </div>
    </BottomSheet>
  )
}

/** icon: любой узел (в том числе свой глиф вместо lucide); iconSize переопределяет размер из CSS,
 *  iconFill заливает контурный силуэт; по умолчанию всё как раньше */
export function MenuItem({ icon, iconSize, iconFill, label, danger, disabled, onClick }: {
  icon: React.ReactNode
  iconSize?: number
  iconFill?: boolean
  label: string
  danger?: boolean
  disabled?: boolean
  onClick: () => void
}) {
  return (
    <button
      className={`${styles.item} ${danger ? styles.danger : ''}`}
      role="menuitem"
      disabled={disabled}
      style={iconSize ? { '--icon-size': `${iconSize}px` } as React.CSSProperties : undefined}
      onClick={onClick}
    >
      <span className={iconFill ? `${styles.icon} ${styles.iconFill}` : styles.icon}>{icon}</span>
      <span className={styles.label}>{label}</span>
    </button>
  )
}

export const MenuDivider = () => <div className={styles.divider} />
