// Молния, как на ПК (src/utils/popularTracks.ts): самые прослушиваемые треки альбома, примерно 3 из 15.
// Помеченные делятся на уровни: верхняя треть хиты. В больших альбомах уровня три: треть топовых, треть хитов, остальные.
const POPULAR_SHARE = 0.2
const THREE_TIERS_FROM = 50

export type Popularity = 'popular' | 'hot' | 'top'

/** «1.2M plays», «816K plays», «12,345 plays» → число. Язык сессии youtubei.js английский */
export function parsePlays(raw: string | undefined): number | null {
  const m = raw?.replace(/,/g, '').match(/([\d.]+)\s*([KMB])?/i)
  if (!m) return null
  const unit = { K: 1e3, M: 1e6, B: 1e9 }[(m[2] ?? '').toUpperCase() as 'K' | 'M' | 'B'] ?? 1
  return Number(m[1]) * unit
}

/** Уровень популярности для каждого трека по числу прослушиваний; меньше трёх известных чисел — без молний */
export function popularityOf(plays: (number | null)[]): (Popularity | undefined)[] {
  const ranked = plays.filter((v): v is number => v != null).sort((a, b) => b - a)
  if (ranked.length < 3) return plays.map(() => undefined)
  const count = Math.ceil(ranked.length * POPULAR_SHARE)
  const threshold = (share: number) => ranked[Math.ceil(count * share) - 1]
  const popular = threshold(1)
  const threeTiers = ranked.length >= THREE_TIERS_FROM
  const top = threeTiers ? threshold(1 / 3) : Infinity
  const hot = threshold(threeTiers ? 2 / 3 : 1 / 3)
  return plays.map(v => (v == null || v < popular ? undefined : v >= top ? 'top' : v >= hot ? 'hot' : 'popular'))
}
