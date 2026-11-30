import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import {
  ChevronDown, ChevronRight, ChevronUp, CircleCheck, Download, Loader2, MessageSquare, MicVocal, MoreVertical,
  Plus, Radio, Repeat, Repeat1, Replace, Share2, Shuffle, SkipBack, SkipForward,
} from 'lucide-react'
import { BlurredBackdrop } from '../atoms/BlurredBackdrop'
import { Cover } from '../atoms/Cover'
import { Marquee } from '../atoms/Marquee'
import { PlayPauseIcon } from '../atoms/PlayPauseIcon'
import { StrictPlayIcon } from '../atoms/StrictPlayIcon'
import { SleepBadge } from '../atoms/SleepBadge'
import { BottomSheet } from '../molecules/BottomSheet'
import { SeekBar } from '../molecules/SeekBar'
import { SwipeCover } from '../molecules/SwipeCover'
import { HeartGlyph } from '../molecules/HeaderToggles'
import { QueuePanel } from './QueuePanel'
import { LyricsPanel } from './LyricsPanel'
import { CommentsPanel } from './CommentsPanel'
import { OverrideSheet } from './OverrideSheet'
import { PlaylistPicker } from './TrackMenu'
import {
  cycleRepeat, next, playList, prev, seek, setAbLoop, setShuffle, toggle, toggleLike, usePlayer, useProgress,
} from '../../api/player'
import { useLoad } from '../../hooks/useLoad'
import { getPanelTrack, getRadio, isYandexId, resolveAlbum } from '../../api/source'
import { downloadTrack, useDownloadState } from '../../api/offline'
import { linkFor, share } from '../../utils/share'
import type { Track } from '../../types'
import { useVerticalDrag } from '../../hooks/gestures'
import { artistsOf, useGoToArtist, useNav } from '../../nav'
import { t } from '../../i18n'
import styles from './NowPlaying.module.css'

type Panel = 'cover' | 'lyrics' | 'comments'

function Progress() {
  const { time, duration } = useProgress()
  const { abLoop } = usePlayer()
  // долгое нажатие ставит отрезок A-B на 30 с, дальше края тянутся или вводятся в шторке
  return (
    <SeekBar
      className={styles.progress}
      time={time}
      duration={duration}
      onSeek={seek}
      loop={abLoop}
      onLongPress={setAbLoop}
      onLoopChange={setAbLoop}
      onClearLoop={() => setAbLoop(null)}
    />
  )
}

/** Размытая обложка как фон. Новая подкладывается поверх старой только когда декодирована и проявляется,
 *  старая снимается по окончании: без размонтирования с пустым кадром фон не мигает при смене трека */
function Backdrop({ src }: { src: string }) {
  const [layers, setLayers] = useState([src])
  useEffect(() => {
    let live = true
    const img = new Image()
    img.src = src
    img.decode().catch(() => {}).then(() => { if (live) setLayers(l => l[l.length - 1] === src ? l : [l[l.length - 1], src]) })
    return () => { live = false }
  }, [src])
  return (
    <>
      {layers.map((url, i) => (
        <div
          key={url}
          className={`${styles.backdrop} ${i ? styles.backdropIn : ''}`}
          onAnimationEnd={() => setLayers(l => l.length > 1 ? [url] : l)}
        >
          <BlurredBackdrop src={url} />
        </div>
      ))}
    </>
  )
}

const MORPH_MS = 340

interface MorphFit { s: number; dx: number; dy: number }
interface CachedMeasure {
  box: { top: number; right: number; bottom: number; left: number }
  items: Array<{ kind: string; s: number; dx: number; dy: number }>
}
interface CachedPartWrite {
  fs: number
  fdx: number
  fdy: number
  marquee?: {
    mw: number
    cs: number
    ce: number
    chevronOffset: number | null
  }
}
interface CachedLayoutItem {
  kind: string
  fit: MorphFit
  parts: CachedPartWrite[]
}

/** Морф мини-плеер <-> плеер: k = 1 плеер свернут в мини-плеер, 0 открыт на весь экран. Экран обрезается от прямоугольника
 *  мини-плеера до полного, обложка, название и play летят из мини-плеера на свои места, остальное проявляется.
 *  Ведут его палец (dragMorph) и open (animateMorph); кадры пишутся прямо в стили, мимо React */
const morph = {
  k: 1,
  target: 1,
  raf: 0,
  /** k в начале жеста: жест подхватывает морф с того места, где тот был */
  from: null as number | null,
  screen: null as HTMLElement | null,
  page: null as HTMLElement | null,
  /** отступы прямоугольника мини-плеера от краев экрана */
  box: { top: 0, right: 0, bottom: 0, left: 0 },
  key: '',
  measureCache: new Map<string, CachedMeasure>(),
  layoutCache: new Map<string, CachedLayoutItem[]>(),
}

function setK(k: number) {
  morph.k = k
  const { screen, page, box: b } = morph
  if (!screen || !page) return
  page.style.setProperty('--k', String(k))
  screen.style.visibility = k < 1 ? 'visible' : ''
  // под конец сворачивания плеер растворяется в мини-плеере под ним
  screen.style.opacity = k ? String(Math.min(1, (1 - k) * 4)) : ''
  // без round: скругленную обрезку Chrome рисует маской и перерисовывает размытый фон каждый кадр
  screen.style.clipPath = k ? `inset(${k * b.top}px ${k * b.right}px ${k * b.bottom}px ${k * b.left}px)` : ''
}

function computePlaceMorph(r: DOMRect, kind: string, src: DOMRect, to: DOMRect, fitWidth: boolean): MorphFit {
  const s = fitWidth ? to.width / src.width : Math.min(to.width / src.width, to.height / src.height)
  const ax = kind === 'text' ? 0 : 0.5
  const dx = to.left + ax * to.width - r.left - s * (src.left + ax * src.width - r.left)
  const dy = to.top + to.height / 2 - r.top - s * (src.top + src.height / 2 - r.top)
  return { s, dx, dy }
}

/** Мерить можно только с обложки (p = 0): иначе в прямоугольниках сидит морф в полоску очереди */
function measureMorph() {
  const page = morph.page
  if (!page) return
  const key = morph.key
  const els = [...page.querySelectorAll<HTMLElement>('[data-morph]')]
  const cached = key ? morph.measureCache.get(key) : undefined
  if (cached) {
    morph.box = cached.box
    for (const el of els) {
      const item = cached.items.find(x => x.kind === el.dataset.morph)
      if (!item) continue
      el.style.setProperty('--ms', String(item.s))
      el.style.setProperty('--mdx', `${item.dx}px`)
      el.style.setProperty('--mdy', `${item.dy}px`)
    }
    return
  }

  // Pass 0 (Write reset): сначала все в покой, потом меряем за один проход
  for (const el of els) {
    el.style.removeProperty('--ms')
    el.style.removeProperty('--mdx')
    el.style.removeProperty('--mdy')
  }

  // Pass 1 (Read only): собираем все прямоугольники до любой записи в DOM
  const r = document.querySelector('[data-mini="box"]')?.getBoundingClientRect()
  const box = r
    ? { top: r.top, right: innerWidth - r.right, bottom: innerHeight - r.bottom, left: r.left }
    : { top: innerHeight, right: 0, bottom: 0, left: 0 }

  const reads: Array<{ el: HTMLElement; kind: string; elRect: DOMRect; srcRect: DOMRect; toRect: DOMRect }> = []
  for (const el of els) {
    const kind = el.dataset.morph!
    const toRect = document.querySelector(`[data-mini="${kind}"]`)?.getBoundingClientRect()
    const src = kind === 'cover' ? el.firstElementChild : kind === 'controls' ? el.querySelector(`.${styles.play}`) : el
    if (toRect && src) {
      reads.push({ el, kind, elRect: el.getBoundingClientRect(), srcRect: src.getBoundingClientRect(), toRect })
    }
  }

  // Pass 2 (Write only): рассчитываем и пишем стили
  morph.box = box
  const items: CachedMeasure['items'] = []
  for (const { el, kind, elRect, srcRect, toRect } of reads) {
    const fit = computePlaceMorph(elRect, kind, srcRect, toRect, false)
    items.push({ kind, ...fit })
    el.style.setProperty('--ms', String(fit.s))
    el.style.setProperty('--mdx', `${fit.dx}px`)
    el.style.setProperty('--mdy', `${fit.dy}px`)
  }
  if (key) morph.measureCache.set(key, { box, items })
}

/** Морф доезжает до target с того места, где он сейчас: после жеста, по тапу, по «назад» */
export function animateMorph(target: 0 | 1) {
  if (morph.target === target && morph.raf) return
  cancelAnimationFrame(morph.raf)
  morph.raf = 0
  morph.target = target
  morph.from = null
  const from = morph.k
  if (from === target) return
  if (from === 0 || from === 1) measureMorph()
  const start = performance.now()
  const ms = MORPH_MS * Math.max(0.5, Math.abs(target - from))
  const step = (now: number) => {
    const t = Math.min(1, Math.max(0, (now - start) / ms))
    // сильное замедление к концу, как у прежнего cubic-bezier(0.32, 0.72, 0, 1)
    setK(from + (target - from) * (1 - (1 - t) ** 4))
    morph.raf = t < 1 ? requestAnimationFrame(step) : 0
  }
  morph.raf = requestAnimationFrame(step)
}

/** Палец ведёт морф: dy от точки касания (вверх минус). Верхний край экрана идёт за пальцем */
export function dragMorph(dy: number) {
  if (morph.from == null) {
    cancelAnimationFrame(morph.raf)
    morph.raf = 0
    morph.from = morph.k
    if (morph.k === 0 || morph.k === 1) measureMorph()
  }
  setK(Math.min(1, Math.max(0, morph.from + dy / Math.max(1, morph.box.top))))
}


function Action({ icon, label, onClick, disabled }: { icon: React.ReactNode; label: string; onClick: () => void; disabled?: boolean }) {
  return (
    <button className={styles.action} onClick={onClick} disabled={disabled}>
      {icon}
      <span>{label}</span>
    </button>
  )
}

/** Быстрые действия под названием, как кнопки у плеера на десктопе */
function Actions({ track, open }: { track: Track; open: boolean }) {
  const nav = useNav()
  const download = useDownloadState(track.videoId)
  const yandex = isYandexId(track.videoId)
  const [sheet, setSheet] = useState<'override' | 'playlist' | null>(null)
  const close = () => setSheet(null)
  // шторки в портале: скрытый плеер их не прячет, закрываем вместе с ним
  useEffect(() => { if (!open) setSheet(null) }, [open])
  const startRadio = async () => {
    try {
      playList([track, ...await getRadio(track.videoId)])
    } catch {
      nav.toast(t('Could not start radio'))
    }
  }
  const save = () => downloadTrack(track).catch(e => nav.toast(t('Download failed: {error}', { error: e instanceof Error ? e.message : String(e) })))
  return (
    <div className={styles.actions}>
      <SleepBadge className={`${styles.action} ${styles.sleep}`} />
      <Action icon={<Share2 size={18} />} label={t('Share')} onClick={() => share(track.title, linkFor('song', track.videoId, track.albumId))} />
      <Action
        icon={download === 'done' ? <CircleCheck size={18} /> : download === 'downloading' ? <Loader2 size={18} className={styles.spin} /> : <Download size={18} />}
        label={download === 'done' ? t('Saved') : download === 'downloading' ? t('Saving') : t('Download')}
        disabled={download !== 'none'}
        onClick={save}
      />
      <Action icon={<Radio size={18} />} label={t('Radio')} onClick={startRadio} />
      {/* плейлисты YouTube и подмена источника (поиск замены на YouTube/SoundCloud) к трекам Яндекса не относятся */}
      {!yandex && <Action icon={<Plus size={18} />} label={t('Playlist')} onClick={() => setSheet('playlist')} />}
      {!yandex && <Action icon={<Replace size={18} />} label={t('Override')} onClick={() => setSheet('override')} />}
      {sheet === 'override' && <OverrideSheet track={track} onClose={close} />}
      {sheet === 'playlist' && (
        <BottomSheet onClose={close}>
          <div className={styles.sheetTitle}>{t('Add to playlist')}</div>
          <PlaylistPicker track={track} onDone={close} />
        </BottomSheet>
      )}
    </div>
  )
}

/** Shuffle, назад, play, вперёд, повтор: у большого плеера и в полоске над очередью.
 *  В полоске (compact) строгий глиф, как у миниплеера; анимированный PlayPauseIcon только у большого плеера */
function Controls({ compact, className = '', ...rest }: { compact?: boolean } & React.HTMLAttributes<HTMLDivElement>) {
  const { playing, loading, shuffle, repeat } = usePlayer()
  const side = compact ? 22 : 24
  const skip = compact ? 26 : 32
  return (
    <div {...rest} className={`${styles.controls} ${compact ? styles.compact : ''} ${className}`}>
      <button className={`${styles.icon} ${styles.side} ${shuffle ? styles.on : ''}`} aria-label={t('Shuffle')} onClick={() => setShuffle(!shuffle)}>
        <Shuffle size={side} />
      </button>
      <button className={`${styles.icon} ${styles.skip}`} aria-label={t('Previous')} onClick={prev}><SkipBack size={skip} fill="currentColor" /></button>
      <button className={styles.play} aria-label={playing ? t('Pause') : t('Play')} onClick={toggle}>
        {compact ? <StrictPlayIcon playing={playing} loading={loading} size={22} /> : <PlayPauseIcon playing={playing} loading={loading} size={30} />}
      </button>
      <button className={`${styles.icon} ${styles.skip}`} aria-label={t('Next')} onClick={next}><SkipForward size={skip} fill="currentColor" /></button>
      <button className={`${styles.icon} ${styles.side} ${repeat !== 'off' ? styles.on : ''}`} aria-label={t('Repeat')} onClick={cycleRepeat}>
        {repeat === 'one' ? <Repeat1 size={side} /> : <Repeat size={side} />}
      </button>
    </div>
  )
}

/** Лайк текущего трека: у большого плеера и в полоске над очередью. Пока статус неизвестен (null), кнопка неактивна */
function LikeButton({ className = '' }: { className?: string }) {
  const { liked } = usePlayer()
  return (
    <button
      className={`${styles.icon} ${liked ? styles.liked : ''} ${className}`}
      aria-label={liked ? t('Unlike') : t('Like')}
      aria-pressed={!!liked}
      disabled={liked == null}
      // в полоске тап мимо кнопок возвращает к плееру
      onClick={e => { e.stopPropagation(); navigator.vibrate?.(10); toggleLike() }}
    >
      <HeartGlyph on={!!liked} size={24} />
    </button>
  )
}

/** Полоска над очередью, в неё сжимается плеер; тап по треку возвращает к плееру */
function QueueBar({ track, onOpen }: { track: Track; onOpen: () => void }) {
  const { time, duration } = useProgress()
  return (
    <div className={styles.queueBar} onClick={onOpen}>
      <div className={styles.queueBarRow}>
        <div data-to="cover"><Cover key={track.videoId} src={track.thumbnail} size={56} /></div>
        <div className={styles.queueBarText} data-to="text">
          <div className={styles.queueBarTitle}>{track.title}</div>
          <div className={styles.queueBarArtist}>{track.artist}</div>
        </div>
        <LikeButton className={styles.queueBarLike} />
      </div>
      <Controls compact data-to="controls" onClick={e => e.stopPropagation()} />
      <div className={styles.queueBarSeek} onClick={e => e.stopPropagation()}>
        <SeekBar compact time={time} duration={duration} onSeek={seek} />
      </div>
    </div>
  )
}

function applyLayout(page: HTMLElement, items: CachedLayoutItem[]) {
  for (const item of items) {
    const el = page.querySelector<HTMLElement>(`[data-morph="${item.kind}"]`)
    if (!el) continue
    el.style.setProperty('--s', String(item.fit.s))
    el.style.setProperty('--dx', `${item.fit.dx}px`)
    el.style.setProperty('--dy', `${item.fit.dy}px`)
    if (item.kind === 'cover') continue
    ;[...el.children].forEach((part, i) => {
      const p = item.parts[i]
      if (!(part instanceof HTMLElement) || !p) return
      part.style.setProperty('--fs', String(p.fs))
      part.style.setProperty('--fdx', `${p.fdx}px`)
      part.style.setProperty('--fdy', `${p.fdy}px`)
      if (p.marquee) {
        const marquee = part.closest<HTMLElement>('[data-marquee]') ?? part.querySelector<HTMLElement>('[data-marquee]')
        if (marquee) {
          marquee.style.setProperty('--mw', `${p.marquee.mw}px`)
          marquee.style.setProperty('--cs', `${p.marquee.cs}px`)
          marquee.style.setProperty('--ce', `${p.marquee.ce}px`)
        }
        if (p.marquee.chevronOffset !== null) {
          part.style.setProperty('--chevron-offset', `${p.marquee.chevronOffset}px`)
        } else {
          part.style.removeProperty('--chevron-offset')
        }
      }
    })
  }
  page.setAttribute('data-morph-ready', '')
}

/** Раскладка морфа в полоску очереди: каждый [data-morph] ложится в [data-to] полоски.
 *  Меряем в покое (p = 0, трансформы нулевые) со строгим разделением Read -> Write, дальше кадры двигает только --p */
function layoutMorph(page: HTMLElement) {
  const key = morph.key
  const cached = key ? morph.layoutCache.get(key) : undefined
  if (cached) {
    applyLayout(page, cached)
    return
  }

  const morphEls = [...page.querySelectorAll<HTMLElement>('[data-morph]')]

  // Pass 0 (Write reset): снимаем data-morph-ready и прежние --mw/--chevron-offset до замера,
  // чтобы [data-marquee] не потерял flex-сжатие до чтения своей ширины в покое (data-moving остается)
  page.removeAttribute('data-morph-ready')
  for (const el of morphEls) {
    if (el.dataset.morph === 'text') {
      el.querySelectorAll<HTMLElement>('[data-marquee]').forEach(m => m.style.removeProperty('--mw'))
      ;[...el.children].forEach(part => {
        if (part instanceof HTMLElement) part.style.removeProperty('--chevron-offset')
      })
    }
  }

  // Pass 1 (Read only): собираем все DOMRect и getComputedStyle за один проход
  interface PartRead {
    part: HTMLElement
    p: DOMRect
    q: DOMRect
    g: DOMRect
    targetFontSize: number
    glyphsFontSize: number
    marquee: HTMLElement | null
    pad: number
    rw: number
  }
  interface ElRead {
    el: HTMLElement
    kind: string
    r: DOMRect
    src: DOMRect
    to: DOMRect
    parts: PartRead[]
  }

  const reads: ElRead[] = []
  for (const el of morphEls) {
    const kind = el.dataset.morph!
    const box = page.querySelector(`[data-to="${kind}"]`)
    if (!box) continue
    const r = el.getBoundingClientRect()
    const srcEl = kind === 'cover' ? el.firstElementChild : el
    if (!srcEl) continue
    // у обложки видимая часть уже самого блока
    const src = kind === 'cover' ? srcEl.getBoundingClientRect() : r
    const to = box.getBoundingClientRect()
    const text = kind === 'text'
    const parts: PartRead[] = []

    if (kind !== 'cover') {
      ;[...el.children].forEach((part, i) => {
        const target = box.children[i]
        if (!(part instanceof HTMLElement) || !target) return
        const p = part.getBoundingClientRect()
        const q = target.getBoundingClientRect()
        const glyphs = text ? part.querySelector('span') ?? part : part
        const g = text ? glyphs.getBoundingClientRect() : p
        const targetFontSize = text ? parseFloat(getComputedStyle(target).fontSize) : 0
        const glyphsFontSize = text ? parseFloat(getComputedStyle(glyphs).fontSize) : 0
        const marquee = text ? part.closest<HTMLElement>('[data-marquee]') ?? part.querySelector<HTMLElement>('[data-marquee]') : null
        const pad = marquee ? 2 * parseFloat(getComputedStyle(marquee).paddingLeft) : 0
        const rw = marquee ? marquee.getBoundingClientRect().width : 0
        parts.push({ part, p, q, g, targetFontSize, glyphsFontSize, marquee, pad, rw })
      })
    }

    reads.push({ el, kind, r, src, to, parts })
  }

  // Pass 2 (Write only): вычисляем трансформы и доводку частей (fitParts) и записываем в стили
  const computed: CachedLayoutItem[] = []
  for (const item of reads) {
    const fit = computePlaceMorph(item.r, item.kind, item.src, item.to, item.kind === 'controls')
    const { s, dx, dy } = fit
    const text = item.kind === 'text'
    item.el.style.setProperty('--s', String(s))
    item.el.style.setProperty('--dx', `${dx}px`)
    item.el.style.setProperty('--dy', `${dy}px`)

    const cachedParts: CachedPartWrite[] = []
    for (const pr of item.parts) {
      const { part, p, q, g, targetFontSize, glyphsFontSize, marquee, pad, rw } = pr
      const k = (text ? targetFontSize / glyphsFontSize : q.width / p.width) / s
      // точка части (левый край строки или центр кнопки) и куда она должна прийти, пересчитанное назад через трансформ блока
      const [ax, ay] = text ? [g.left, g.top + g.height / 2] : [p.left + p.width / 2, p.top + p.height / 2]
      const bx = item.r.left + ((text ? q.left : q.left + q.width / 2) - item.r.left - dx) / s
      const by = item.r.top + (q.top + q.height / 2 - item.r.top - dy) / s
      const ox = text ? p.left : p.left + p.width / 2
      const oy = p.top + p.height / 2
      const fdx = bx - ox - k * (ax - ox)
      const fdy = by - oy - k * (ay - oy)

      part.style.setProperty('--fs', String(k))
      part.style.setProperty('--fdx', `${fdx}px`)
      part.style.setProperty('--fdy', `${fdy}px`)

      let marqueeData: CachedPartWrite['marquee']
      if (marquee) {
        // статичная ширина max(rw, fw) и обрезка clip-path: покрывает как fw < rw, так и fw > rw без reflow
        const fw = q.width / (s * k) + pad
        const mw = Math.max(rw, fw)
        const cs = Math.max(0, mw - rw)
        const ce = Math.max(0, mw - fw)
        const chevronOffset = marquee !== part ? rw - mw : null
        marquee.style.setProperty('--mw', `${mw}px`)
        marquee.style.setProperty('--cs', `${cs}px`)
        marquee.style.setProperty('--ce', `${ce}px`)
        if (chevronOffset !== null) {
          part.style.setProperty('--chevron-offset', `${chevronOffset}px`)
        }
        marqueeData = { mw, cs, ce, chevronOffset }
      }
      cachedParts.push({ fs: k, fdx, fdy, marquee: marqueeData })
    }

    computed.push({ kind: item.kind, fit, parts: cachedParts })
  }

  page.setAttribute('data-morph-ready', '')
  if (key) morph.layoutCache.set(key, computed)
}

interface Props {
  open: boolean
  onClose: () => void
  /** «назад» из очереди сначала возвращает к плееру; true = обработано */
  backRef: React.RefObject<(() => boolean) | null>
}

export function NowPlaying({ open, onClose, backRef }: Props) {
  const { queue, index, playing, loading, error } = usePlayer()
  const nav = useNav()
  const goToArtist = useGoToArtist()
  const [panel, setPanel] = useState<Panel>('cover')
  const [albumBusy, setAlbumBusy] = useState(false)
  const scroller = useRef<HTMLDivElement>(null)
  const page = useRef<HTMLElement>(null)
  const progress = useRef(0)
  const inQueueRef = useRef(false)
  const frame = useRef(0)
  const track = queue[index]

  // плеер и очередь: две позиции одной прокрутки со снапом, плеер при этом стоит на месте (sticky) и сжимается в полоску
  const scrollTo = (to: 0 | 1) => scroller.current?.scrollTo({ top: to * scroller.current.scrollHeight, behavior: 'smooth' })
  backRef.current = () => {
    if (progress.current <= 0.5) return false
    scrollTo(0)
    return true
  }

  // очередь открывается с текущего трека, сыгранные выше; выравниваем, пока ее не видно
  const alignQueue = () => {
    const list = scroller.current?.querySelector<HTMLElement>('[data-queue]')
    const cur = list?.querySelector<HTMLElement>('[data-current]')
    if (!list || !cur) return
    // короткий хвост не дает докрутить до текущего: встаем на границу строки, чтобы сверху не торчал обрезок
    const max = Math.min(cur.offsetTop, list.scrollHeight - list.clientHeight)
    let top = 0
    for (const child of list.children) {
      const t = (child as HTMLElement).offsetTop
      if (t <= max) top = t
      else break
    }
    if (list.scrollTop !== top) list.scrollTop = top
  }

  const syncScroll = () => {
    const el = scroller.current
    if (!el || !page.current) return
    const p = Math.min(1, el.scrollTop / Math.max(1, el.scrollHeight - el.clientHeight))
    // бегущая строка встает (data-moving) до замера: иначе текст меряется сдвинутым на середине круга
    if (progress.current === 0 && p > 0) {
      page.current.toggleAttribute('data-moving', true)
      layoutMorph(page.current)
    }
    if (p === 0) {
      alignQueue()
      page.current.removeAttribute('data-morph-ready')
    }
    progress.current = p
    page.current.style.setProperty('--p', String(p))
    page.current.toggleAttribute('data-moving', p > 0)
    const q = p > 0.5
    if (q !== inQueueRef.current) {
      inQueueRef.current = q
      morph.screen?.classList.toggle(styles.inQueue, q)
    }
  }
  const onScroll = () => {
    if (frame.current) return
    frame.current = requestAnimationFrame(() => {
      frame.current = 0
      syncScroll()
    })
  }

  // у треков из лент (Listen again, Top songs) альбома в строке нет: узнаем его у панели, тем же кэшем, что меню трека
  const albumLookup = useLoad(track && !track.albumId && !track.album && !isYandexId(track.videoId) ? `panel-track:${track.videoId}` : null, () => getPanelTrack(track!.videoId))
  const albumId = track ? (track.albumId ?? (albumLookup.data?.videoId === track.videoId ? albumLookup.data.albumId : undefined)) : undefined
  const ym = track ? isYandexId(track.videoId) : false
  // комментариев у Яндекса нет: панель, оставшаяся с прошлого трека, уступает обложке
  const view = ym && panel === 'comments' ? 'cover' : panel
  const morphKey = track ? `${track.videoId}|${view}|${Boolean(albumId || track.album)}|${innerWidth}x${innerHeight}` : ''

  const lastTrackRef = useRef('')
  useLayoutEffect(() => {
    const vid = track?.videoId ?? ''
    if (lastTrackRef.current !== vid) {
      lastTrackRef.current = vid
      morph.measureCache.clear()
      morph.layoutCache.clear()
    }
    morph.key = morphKey
  }, [morphKey, track?.videoId])

  useEffect(() => {
    const onResize = () => {
      morph.measureCache.clear()
      morph.layoutCache.clear()
      page.current?.querySelectorAll<HTMLElement>('[data-morph="text"] [data-marquee]').forEach(m => m.style.removeProperty('--mw'))
    }
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])

  // плеер открывается и сворачивается в мини-плеер всегда с обложки: прокрутку сбрасываем до отрисовки и сразу,
  // а не кадром позже, потому что морф меряется от обложки (иначе после старта он мог открыться и на очереди)
  const prevOpen = useRef(open)
  useLayoutEffect(() => {
    scroller.current?.scrollTo({ top: 0 })
    syncScroll()
    animateMorph(open ? 0 : 1)
  }, [open])
  useLayoutEffect(() => {
    if (prevOpen.current !== open) {
      prevOpen.current = open
      return
    }
    if (progress.current === 0) alignQueue()
  }, [open, queue, index])

  // свайп вниз сворачивает плеер в мини-плеер, палец ведёт морф за собой
  const armed = useRef(false)
  const endDrag = (close: boolean) => {
    if (!armed.current) return
    armed.current = false
    animateMorph(close ? 1 : 0)
    if (close) onClose()
    // если за время жеста прокрутка всё же уехала к очереди, возвращаем плеер на место: прерванный жест ничего не оставляет
    else if (progress.current > 0) scrollTo(0)
  }
  const drag = useVerticalDrag({
    onMove: dy => { if (armed.current) dragMorph(Math.max(0, dy)) },
    // жест кончается только закрытием или возвратом, прокрутка к очереди от него не стартует (pan-x на зонах жеста).
    // Рывок вверх перед отпусканием читается как «передумал»: возврат, даже если палец успел уйти далеко вниз
    onEnd: (dy, v) => endDrag(v > 0.5 || (dy > 120 && v > -0.3)),
    onCancel: () => endDrag(false),
    // первым пошёл вверх: это прокрутка текстов, плеер до конца касания не трогаем
    owns: dy => {
      armed.current &&= dy > 0
      return armed.current
    },
  })
  // тексты и комментарии прокручиваются сами: закрывает только жест, начатый у самого их верха
  const closeDrag = {
    ...drag,
    onTouchStart(e: React.TouchEvent) {
      armed.current = (e.currentTarget.querySelector('[data-scroll]')?.scrollTop ?? 0) < 1
      drag.onTouchStart(e)
    },
  }

  if (!track) return null
  const togglePanel = (p: Panel) => setPanel(cur => (cur === p ? 'cover' : p))
  // без альбома переходить некуда, тогда название остаётся обычным текстом; id альбома может понадобиться выяснить
  const title = <Marquee key={track.videoId} text={track.title} className={styles.title} />
  const goToAlbum = () => {
    if (albumId) return nav.push({ type: 'collection', id: albumId, kind: 'album' })
    setAlbumBusy(true)
    resolveAlbum(track)
      .then(id => id ? nav.push({ type: 'collection', id, kind: 'album' }) : nav.toast(t('Could not find the album')))
      .catch(() => nav.toast(t('Could not find the album')))
      .finally(() => setAlbumBusy(false))
  }

  return (
    <div
      ref={el => { morph.screen = el }}
      className={`${styles.screen} ${open ? styles.open : ''} ${inQueueRef.current ? styles.inQueue : ''}`}
      aria-hidden={!open}
    >
      {track.thumbnail && <Backdrop src={track.thumbnail} />}

      <div ref={scroller} className={styles.scroller} onScroll={onScroll}>
        <div className={styles.snapTop} />
        <section ref={el => { page.current = el; morph.page = el }} className={`${styles.page} ${styles.playerPage}`}>
          <QueueBar track={track} onOpen={() => scrollTo(0)} />

          <div className={`${styles.top} ${styles.fade}`} {...closeDrag}>
            <button className={styles.icon} aria-label={t('Close')} onClick={onClose}><ChevronDown size={26} /></button>
            <span className={styles.topSpacer} />
            <button className={`${styles.icon} ${styles.toggle} ${view === 'lyrics' ? styles.panelOn : ''}`} aria-label={t('Lyrics')} aria-pressed={view === 'lyrics'} onClick={() => togglePanel('lyrics')}>
              <MicVocal size={22} />
            </button>
            {!ym && (
              <button className={`${styles.icon} ${styles.toggle} ${view === 'comments' ? styles.panelOn : ''}`} aria-label={t('Comments')} aria-pressed={view === 'comments'} onClick={() => togglePanel('comments')}>
                <MessageSquare size={22} />
              </button>
            )}
            <button className={styles.icon} aria-label={t('More')} onClick={() => nav.openTrackMenu(track, { fromPlayer: true })}><MoreVertical size={22} /></button>
          </div>

          <div
            className={`${styles.main} ${view === 'cover' ? `${styles.morph} ${styles.dragPane}` : styles.fade}`}
            data-morph={view === 'cover' ? 'cover' : undefined}
            {...closeDrag}
          >
            {view === 'cover' && (
              <SwipeCover className={`${styles.coverWrap} ${loading ? styles.coverLoading : ''} ${playing || loading ? '' : styles.coverPaused}`} coverClassName={styles.bigCover} />
            )}
            {view === 'lyrics' && <LyricsPanel track={track} />}
            {view === 'comments' && <CommentsPanel track={track} />}
          </div>

          <div className={styles.lower}>
            <div className={styles.info}>
              <div className={`${styles.infoText} ${styles.morph}`} data-morph="text">
                {albumId || track.album ? (
                  <button className={styles.titleBtn} disabled={albumBusy} onClick={goToAlbum}>
                    {title}
                    <ChevronRight className={styles.titleChevron} size={22} />
                  </button>
                ) : title}
                <Marquee
                  key={`${track.videoId}-artist`}
                  text={track.artist}
                  className={`${styles.artist} ${artistsOf(track).length ? styles.link : ''}`}
                  onClick={() => goToArtist(track)}
                />
              </div>
              <LikeButton className={styles.fade} />
            </div>

            <div className={styles.fade}>
              <Actions track={track} open={open} />
              {error && <div className={styles.error}>{error}</div>}
              <Progress />
            </div>

            <Controls className={styles.morph} data-morph="controls" />

            <button className={`${styles.upNext} ${styles.fade}`} onClick={() => scrollTo(1)}>
              <ChevronUp size={16} className={styles.upNextIcon} />
              <span className={styles.upNextLabel}>{t('Up next')}</span>
              {queue[index + 1] && <span className={styles.upNextTitle}>{queue[index + 1].title}</span>}
            </button>
          </div>
        </section>

        <section className={`${styles.page} ${styles.queuePage}`}>
          <div className={styles.queueLabel}>{t('Queue')}</div>
          <QueuePanel />
        </section>
      </div>
    </div>
  )
}

