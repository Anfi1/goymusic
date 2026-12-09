import { memo } from 'react'
import styles from './Cover.module.css'

export const Cover = memo(function Cover({
  src,
  size,
  round,
  eager = false,
  noFade = false,
  className = '',
}: {
  src: string
  size?: number
  round?: boolean
  eager?: boolean
  noFade?: boolean
  className?: string
}) {
  return (
    <div
      className={`${styles.cover} ${round ? styles.round : ''} ${eager || noFade ? styles.eager : ''} ${className}`}
      style={size ? { width: size, height: size } : undefined}
    >
      {src && (
        <img
          src={src}
          alt=""
          loading={eager ? 'eager' : 'lazy'}
          decoding="async"
          referrerPolicy="no-referrer"
          onError={e => { e.currentTarget.style.visibility = 'hidden' }}
        />
      )}
    </div>
  )
})
