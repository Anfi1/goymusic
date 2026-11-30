import styles from './Cover.module.css'

export function Cover({ src, size, round, eager = false, className = '' }: { src: string; size?: number; round?: boolean; eager?: boolean; className?: string }) {
  return (
    <div className={`${styles.cover} ${round ? styles.round : ''} ${eager ? styles.eager : ''} ${className}`} style={size ? { width: size, height: size } : undefined}>
      {src && (
        <img
          src={src}
          alt=""
          loading={eager ? 'eager' : 'lazy'}
          decoding={eager ? 'async' : undefined}
          referrerPolicy="no-referrer"
          onError={e => { e.currentTarget.style.visibility = 'hidden' }}
        />
      )}
    </div>
  )
}
