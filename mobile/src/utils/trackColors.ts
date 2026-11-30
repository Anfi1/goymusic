import { CapacitorHttp } from '@capacitor/core'

type RGB = [number, number, number]

/** Тёмный насыщенный тон, на котором читается белый текст */
export function tone([r, g, b]: RGB): string {
  r /= 255; g /= 255; b /= 255
  const max = Math.max(r, g, b), min = Math.min(r, g, b)
  const l = (max + min) / 2
  const d = max - min
  const s = d === 0 ? 0 : d / (1 - Math.abs(2 * l - 1))
  let h = 0
  if (d) h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4
  h = Math.round(h * 60 + 360) % 360
  // почти серое (белая, чёрная, серая обложка) остаётся серым: у светлых пикселей насыщенность HSL раздувает
  // шум JPEG до полной, и белая обложка давала случайный фиолетовый. Цвет набирает силу по мере разброса каналов
  const vivid = Math.min(1, Math.max(0, (d - 0.06) / 0.12))
  const sat = Math.min(0.8, Math.max(0.35, s * 1.4)) * vivid
  const light = Math.min(0.34, Math.max(0.2, l * 0.6))
  return `hsl(${h} ${Math.round(sat * 100)}% ${Math.round(light * 100)}%)`
}

const HUE_BINS = 12
/** разброс каналов, с которого пиксель считается цветным, а не серым */
const CHROMATIC = 0.12
/** доля цветных пикселей, ниже которой обложка считается чёрно-белой */
const COLORED_SHARE = 0.15
/** второй цвет берём, только если он занимает заметную часть от первого */
const SECOND_SHARE = 0.35

/** Преобладающие цвета: пиксели раскладываются по оттенку, побеждает самый частый; серые пиксели в счёт не идут,
 *  пока цветных хватает. Второй цвет — следующий по частоте оттенок, а если он редкий, тот же первый */
export function dominant(px: ArrayLike<number>): [RGB, RGB] {
  const bins = Array.from({ length: HUE_BINS }, () => ({ n: 0, sum: [0, 0, 0] as RGB }))
  const all: RGB = [0, 0, 0]
  let total = 0, colored = 0
  for (let i = 0; i < px.length; i += 4) {
    const r = px[i], g = px[i + 1], b = px[i + 2]
    total++
    all[0] += r; all[1] += g; all[2] += b
    const max = Math.max(r, g, b), d = max - Math.min(r, g, b)
    if (d / 255 < CHROMATIC) continue
    const h = ((max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4) * 60 + 360) % 360
    const bin = bins[Math.floor(h / (360 / HUE_BINS)) % HUE_BINS]
    bin.n++
    bin.sum[0] += r; bin.sum[1] += g; bin.sum[2] += b
    colored++
  }
  const mean = (sum: RGB, n: number): RGB => [sum[0] / n, sum[1] / n, sum[2] / n]
  if (colored < total * COLORED_SHARE) { const grey = mean(all, total || 1); return [grey, grey] }
  const [first, second] = [...bins].sort((a, b) => b.n - a.n)
  const main = mean(first.sum, first.n)
  return [main, second.n >= first.n * SECOND_SHARE ? mean(second.sum, second.n) : main]
}

const cache = new Map<string, Promise<[string, string] | null>>()
const ready = new Map<string, [string, string]>()

/** Два тона обложки (преобладающий и следующий за ним); null, если картинку не удалось прочитать */
export function coverColors(url: string): Promise<[string, string] | null> {
  let p = cache.get(url)
  if (!p) cache.set(url, p = readColors(url).then(c => { ready.set(url, c); return c }, () => null))
  return p
}

/** Уже посчитанные цвета, без ожидания: шторке, чтобы открыться сразу подкрашенной */
export const knownColors = (url: string) => ready.get(url)

const SAMPLE = 16

async function readColors(url: string): Promise<[string, string]> {
  const img = new Image()
  // картинку берём нативно: canvas с чужого домена без CORS не отдаёт пиксели
  img.src = url.startsWith('data:') ? url : `data:image/jpeg;base64,${(await CapacitorHttp.get({ url: url.replace(/=w\d+-h\d+/, '=w64-h64'), responseType: 'blob' })).data}`
  await img.decode()
  const canvas = document.createElement('canvas')
  canvas.width = canvas.height = SAMPLE
  const ctx = canvas.getContext('2d')!
  ctx.drawImage(img, 0, 0, SAMPLE, SAMPLE)
  const [a, b] = dominant(ctx.getImageData(0, 0, SAMPLE, SAMPLE).data)
  return [tone(a), tone(b)]
}

let current = ''

/** Цвета обложки играющего трека в --bg1/--bg2: из них собран фон приложения */
export async function applyTrackColors(url: string) {
  if (!url || url === current) return
  current = url
  const colors = await coverColors(url)
  // фон не критичен: без цветов остаётся прежний
  if (!colors || url !== current) return
  const root = document.documentElement.style
  root.setProperty('--bg1', colors[0])
  root.setProperty('--bg2', colors[1])
}

if (import.meta.env.DEV) {
  console.assert(tone([255, 0, 0]) === 'hsl(0 80% 30%)' && tone([128, 128, 128]).startsWith('hsl(0 0%'), 'tone')
  const fill = (parts: [RGB, number][]) => parts.flatMap(([c, n]) => Array.from({ length: n }, () => [...c, 255]).flat())
  const red: RGB = [200, 30, 30], blue: RGB = [30, 60, 200], white: RGB = [250, 250, 250]
  console.assert(dominant(fill([[white, 60], [red, 40]]))[0][0] === 200, 'цветное пятно на белом побеждает белый')
  console.assert(dominant(fill([[white, 95], [red, 5]]))[0][0] > 240, 'почти целиком белая обложка остаётся серой')
  console.assert(dominant(fill([[red, 60], [blue, 40]]))[1][2] === 200 && dominant(fill([[red, 90], [blue, 10]]))[1][0] === 200, 'второй цвет только заметный')
  console.assert(/ 0% /.test(tone([250, 246, 255])) && / 0% /.test(tone([12, 10, 16])), 'почти белое и почти чёрное без цвета')
}
