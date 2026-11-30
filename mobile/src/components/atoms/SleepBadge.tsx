import { Moon } from 'lucide-react'
import { usePlayer, useSleepTimer } from '../../api/player'
import { t } from '../../i18n'

/** Остаток sleep-таймера: минуты или «конец трека»; без таймера ничего не рисует */
export function SleepBadge({ className, iconSize = 14 }: { className?: string; iconSize?: number }) {
  const minutes = useSleepTimer()
  const { stopAtTrackEnd } = usePlayer()
  if (minutes == null && !stopAtTrackEnd) return null
  return (
    <span className={className} aria-label={t('Sleep timer')}>
      <Moon size={iconSize} />
      {minutes != null ? t('{n} min', { n: minutes }) : t('End of track')}
    </span>
  )
}
