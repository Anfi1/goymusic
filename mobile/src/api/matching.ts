import type { Track } from '../types.ts'

// Сопоставление названий между источниками (чистое: гоняется в scripts/check-yandex.ts)


// «(feat. X)», «- Remastered 2011», «(Classic Version)» у Spotify и YT Music пишутся по-разному, в сравнении не участвуют.
// Другую версию (акустика, перезапись) при этом отличит длительность: без неё строка уйдёт на проверку
export const NOISE = /\s*[([](feat\.?|ft\.?|with|prod\.?)\s[^)\]]*[)\]]|\s*[([](?![^)\]]*(karaoke|instrumental|acoustic|live|cover))[^)\]]*(remaster|version|mono|stereo)[^)\]]*[)\]]|\s+-\s+.*(remaster|version|mono|stereo|edit).*$/gi

// кириллица латиницей: у одного артиста в Spotify и YT Music бывают разные алфавиты (Порнофильмы и Pornofilmy)
const CYR = 'а:a б:b в:v г:g д:d е:e ё:e ж:zh з:z и:i й:y к:k л:l м:m н:n о:o п:p р:r с:s т:t у:u ф:f х:kh ц:ts ч:ch ш:sh щ:sch ъ: ы:y ь: э:e ю:yu я:ya'
const TRANSLIT = new Map(CYR.split(' ').map(p => p.split(':') as [string, string]))

export const normalize = (s: string) => s.replace(NOISE, '').toLowerCase().replace(/[а-яё]/g, c => TRANSLIT.get(c) ?? c)
  .normalize('NFKD').replace(/\p{M}/gu, '').replace(/&/g, ' and ').replace(/[^\p{L}\p{N}]+/gu, ' ').trim()

/** Коэффициент Дайса по биграммам: 1 для одинаковых строк, устойчив к перестановкам слов */
export function similarity(a: string, b: string): number {
  const x = normalize(a).replace(/ /g, ''), y = normalize(b).replace(/ /g, '')
  if (x === y) return 1
  if (x.length < 2 || y.length < 2) return 0
  const grams = new Map<string, number>()
  for (let i = 0; i < x.length - 1; i++) grams.set(x.slice(i, i + 2), (grams.get(x.slice(i, i + 2)) ?? 0) + 1)
  let hits = 0
  for (let i = 0; i < y.length - 1; i++) {
    const n = grams.get(y.slice(i, i + 2))
    if (n) { hits++; grams.set(y.slice(i, i + 2), n - 1) }
  }
  return (2 * hits) / (x.length + y.length - 2)
}

/** Лучший кандидат для затравки из другого источника; null, если похожего нет (порог по названию и артисту) */
export function pickMatch(seed: Track, candidates: Track[]): Track | null {
  const artists = (t: Track) => [t.artist, ...t.artist.split(/,\s|\s&\s/)]
  const scored = candidates.map(t => {
    const title = similarity(seed.title, t.title)
    const artist = Math.max(...artists(seed).flatMap(a => artists(t).map(b => similarity(a, b))))
    // длительность только разрешает ничью между версиями: у части результатов её нет
    const close = seed.duration && t.duration && Math.abs(seed.duration - t.duration) <= 5 ? 0.1 : 0
    return { t, title, artist, score: 0.55 * title + 0.45 * artist + close }
  }).filter(c => c.title >= 0.75 && c.artist >= 0.6)
  return scored.sort((a, b) => b.score - a.score)[0]?.t ?? null
}

const keyOf = (t: Track) => normalize(`${t.artist} ${t.title}`)

/** Радио из нескольких источников: по очереди из каждого, без треков из очереди и без дублей между источниками */
export function mixRadio(lists: Track[][], queue: Track[]): Track[] {
  const seen = new Set(queue.flatMap(t => [t.videoId, keyOf(t)]))
  const out: Track[] = []
  for (let pos = 0; lists.some(l => pos < l.length); pos++) {
    for (const l of lists) {
      const t = l[pos]
      if (!t || seen.has(t.videoId) || seen.has(keyOf(t))) continue
      seen.add(t.videoId).add(keyOf(t))
      out.push(t)
    }
  }
  return out
}
