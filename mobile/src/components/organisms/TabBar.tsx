import { AudioLines, Compass, House, Library } from 'lucide-react'
import { t } from '../../i18n'
import styles from './TabBar.module.css'

export type Tab = 'home' | 'wave' | 'explore' | 'library'

const TABS = [
  { id: 'home', label: 'Home', Icon: House },
  { id: 'wave', label: 'My Wave', Icon: AudioLines },
  { id: 'explore', label: 'Explore', Icon: Compass },
  { id: 'library', label: 'Library', Icon: Library },
] as const

export function TabBar({ tab, onSelect }: { tab: Tab; onSelect: (t: Tab) => void }) {
  return (
    <nav className={styles.bar}>
      {TABS.map(({ id, label, Icon }) => (
        <button key={id} className={`${styles.tab} ${tab === id ? styles.active : ''}`} onClick={() => onSelect(id)}>
          <Icon size={22} strokeWidth={tab === id ? 2.4 : 1.8} />
          <span>{t(label)}</span>
        </button>
      ))}
    </nav>
  )
}
