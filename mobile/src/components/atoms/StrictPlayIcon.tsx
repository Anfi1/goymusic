import { Loader2 } from 'lucide-react'

interface Props {
  playing: boolean
  /** поток грузится: вместо глифа спиннер того же размера */
  loading?: boolean
  size?: number
  /** заливка глифа, по умолчанию цвет текста */
  fill?: string
  className?: string
}

// Треугольник сдвинут вправо относительно бокса: масса глифа слева, без сдвига он читается уехавшим влево.
// Высота обоих глифов одинаковая (4..20), чтобы play и pause менялись без скачка размера.
const PLAY = <path d="M7 4v16l13-8z" />
const PAUSE = <path d="M6 4h4.5v16H6zM13.5 4H18v16h-4.5z" />

/** Строгие solid-иконки play/pause: единый источник правды для всех кнопок вне большого плеера.
 *  Свой глиф, а не lucide: у lucide Play и Pause путь контурный, поэтому fill заливает только замкнутый контур,
 *  а strokeWidth утолщает обводку — увеличение толщины даёт жирный контур, а не залитую иконку.
 *  Состояние переключается подменой пути, без наложения и кроссфейда: два глифа разной формы мылят друг друга */
export function StrictPlayIcon({ playing, loading, size = 24, fill = 'currentColor', className }: Props) {
  if (loading) return <Loader2 size={size} className={className} style={{ animation: 'spin 0.9s linear infinite' }} />
  return (
    <svg className={className} width={size} height={size} viewBox="0 0 24 24" fill={fill} aria-hidden focusable="false">
      {playing ? PAUSE : PLAY}
    </svg>
  )
}
