import { useEffect, useRef, useState } from 'react'
import styles from './BlurredBackdrop.module.css'

const SIZE = 64
const PAD = 18
const TMP = SIZE + PAD * 2
const FILTER = 'blur(6px) saturate(1.8) brightness(0.45)'
const CACHE_LIMIT = 16

const cache = new Map<string, HTMLCanvasElement>()

let filterSupported: boolean | null = null
function hasCanvasFilter(): boolean {
  if (filterSupported !== null) return filterSupported
  try {
    const c = document.createElement('canvas')
    const ctx = c.getContext('2d')
    if (!ctx || !('filter' in ctx)) return (filterSupported = false)
    ctx.filter = 'blur(1px)'
    return (filterSupported = ctx.filter === 'blur(1px)')
  } catch {
    return (filterSupported = false)
  }
}

function smallCoverUrl(src: string): string {
  return src.replace(/=w\d+-h\d+/, '=w64-h64')
}

function remember(key: string, canvas: HTMLCanvasElement) {
  if (cache.has(key)) cache.delete(key)
  cache.set(key, canvas)
  if (cache.size > CACHE_LIMIT) {
    const oldest = cache.keys().next().value
    if (oldest !== undefined) cache.delete(oldest)
  }
}

/**
 * Пререндерит размытую обложку один раз на offscreen-канвас 64x64 при смене src.
 * При CORS-ошибке или отсутствии ctx.filter откатывается на облегченный CSS-фолбек.
 */
export function BlurredBackdrop({ src, className = '' }: { src?: string; className?: string }) {
  const canvasRef = useRef<HTMLCanvasElement>(null)
  const [prevSrc, setPrevSrc] = useState(src)
  const [fallback, setFallback] = useState(() => !hasCanvasFilter())

  if (prevSrc !== src) {
    setPrevSrc(src)
    setFallback(!hasCanvasFilter())
  }

  useEffect(() => {
    if (!src || fallback) return
    if (!hasCanvasFilter()) {
      setFallback(true)
      return
    }

    const paint = (source: HTMLCanvasElement) => {
      const target = canvasRef.current
      const ctx = target?.getContext('2d')
      if (!target || !ctx) return false
      ctx.clearRect(0, 0, SIZE, SIZE)
      ctx.drawImage(source, 0, 0, SIZE, SIZE)
      return true
    }

    const cached = cache.get(src)
    if (cached && paint(cached)) return

    canvasRef.current?.getContext('2d')?.clearRect(0, 0, SIZE, SIZE)

    let live = true
    const img = new Image()
    img.crossOrigin = 'anonymous'
    img.referrerPolicy = 'no-referrer'

    img.onload = () => {
      if (!live) return
      try {
        const tmp = document.createElement('canvas')
        tmp.width = TMP
        tmp.height = TMP
        const tmpCtx = tmp.getContext('2d')
        if (!tmpCtx) {
          setFallback(true)
          return
        }
        const iw = img.naturalWidth || SIZE
        const ih = img.naturalHeight || SIZE
        const scale = Math.max(TMP / iw, TMP / ih)
        const dw = iw * scale
        const dh = ih * scale
        // Рисуем с запасом по краям и кропаем центр, чтобы blur не давал темную рамку
        tmpCtx.filter = FILTER
        tmpCtx.drawImage(img, (TMP - dw) / 2, (TMP - dh) / 2, dw, dh)

        const out = document.createElement('canvas')
        out.width = SIZE
        out.height = SIZE
        const outCtx = out.getContext('2d')
        if (!outCtx) {
          setFallback(true)
          return
        }
        outCtx.drawImage(tmp, PAD, PAD, SIZE, SIZE, 0, 0, SIZE, SIZE)
        remember(src, out)
        paint(out)
      } catch {
        setFallback(true)
      }
    }

    img.onerror = () => {
      if (live) setFallback(true)
    }

    img.src = smallCoverUrl(src)
    return () => { live = false }
  }, [src, fallback])

  if (!src) return null

  if (fallback) {
    return (
      <div
        className={`${className} ${styles.fallback}`.trim()}
        style={{ backgroundImage: `url("${src}")` }}
      />
    )
  }

  return (
    <canvas
      ref={canvasRef}
      width={SIZE}
      height={SIZE}
      className={`${className} ${styles.canvas}`.trim()}
    />
  )
}
