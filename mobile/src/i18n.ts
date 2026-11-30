import { settings } from './api/settings'
import { ru } from './i18n.ru'

export type Lang = 'en' | 'ru'

type Vars = Record<string, string | number>

// формы ru по числу: 1 трек, 2 трека, 5 треков (11-14 всегда «треков»)
function pluralRu(n: number, forms: string[]): string {
  const [one, few, many] = forms
  const m10 = n % 10, m100 = n % 100
  if (m10 === 1 && m100 !== 11) return one
  if (m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14)) return few
  return many ?? few
}

/** Строка UI по её английскому тексту: он же ключ словаря, нет перевода = остаётся английский.
 *  Подстановки {name} из vars; перевод с формами через «|» выбирает форму по vars.n.
 *  Язык читается при вызове: при смене приложение перерисовывается целиком (main.tsx) */
export function t(en: string, vars?: Vars): string {
  let s = settings.get().lang === 'ru' ? ru[en] ?? en : en
  if (s.includes('|') && typeof vars?.n === 'number') s = pluralRu(vars.n, s.split('|'))
  return vars ? s.replace(/\{(\w+)\}/g, (m, k) => (k in vars ? String(vars[k]) : m)) : s
}

export const useLang = (): Lang => settings.use(s => s.lang)

if (import.meta.env.DEV) {
  const forms = ['{n} трек', '{n} трека', '{n} треков']
  console.assert([1, 2, 5, 11, 21, 22, 112].map(n => pluralRu(n, forms).replace('{n}', String(n))).join() ===
    '1 трек,2 трека,5 треков,11 треков,21 трек,22 трека,112 треков', 'pluralRu')
}
