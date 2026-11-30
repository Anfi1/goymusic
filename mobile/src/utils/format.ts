import { t } from '../i18n'

export function fmtTime(s: number): string {
  if (!Number.isFinite(s) || s < 0) s = 0
  const pad = (n: number) => Math.floor(n).toString().padStart(2, '0')
  const h = Math.floor(s / 3600)
  const m = Math.floor(s / 60) % 60
  return h ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`
}

export function fmtSize(bytes: number): string {
  return bytes >= 1e9 ? t('{size} GB', { size: (bytes / 1e9).toFixed(1) }) : t('{size} MB', { size: Math.round(bytes / 1e6) })
}
