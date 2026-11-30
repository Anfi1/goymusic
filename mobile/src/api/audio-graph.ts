// Усиление выше единицы громкости элемента: не-YouTube источники идут через Web Audio
// (<audio> → MediaElementSource → GainNode → лимитер → выход), YouTube остаётся на audio.volume.
//
// Почему YouTube в граф нельзя: googlevideo шлёт Access-Control-Allow-Origin только music.youtube.com,
// а Chromium глушит элемент с CORS-чужим ресурсом, проведённый через MediaElementSource, и отвязать
// элемент от графа нельзя. Поэтому у каждого плеера два элемента: обычный и «графовый» (createPair).
// Нативный прокси Capacitor сделал бы поток своим, но ломает Range (зависают старт с позиции и перемотка).

/**
 * Потолок усиления +6 дБ. Типичный тихий источник (-18..-20 LUFS) поднимается к -12..-14, пики сверху ловит лимитер.
 * Тише -20 LUFS обычно либо очень динамичная запись (классика: пики пришлось бы давить на 6+ дБ, это слышно),
 * либо запись с шумом, который поднимать незачем.
 */
const MAX_BOOST = 2

let ctx: AudioContext | null = null
let input: AudioNode | null = null
let output: AudioNode | null = null
/** Web Audio недоступен (нет конструктора или он бросает): больше не пробуем, всё играет обычным путём */
let broken = false
const gains = new WeakMap<HTMLMediaElement, GainNode>()

/**
 * Общий вход графа: лимитер на -1,5 dBFS. DynamicsCompressor с ratio 20, жёстким коленом и атакой 1 мс при
 * встроенном предпросмотре 6 мс работает почти как brickwall. Узел по спецификации сам добавляет
 * makeup-усиление (0,6 степени от усиления полной шкалы, тут +0,86 дБ), без компенсации уровни уехали бы
 * на столько же вверх: снимаем его gain-узлом после лимитера.
 */
function graphInput(): AudioNode | null {
  if (input || broken) return input
  try {
    ctx = new AudioContext({ latencyHint: 'playback' })
    const limiter = new DynamicsCompressorNode(ctx, { threshold: -1.5, knee: 0, ratio: 20, attack: 0.001, release: 0.1 })
    const fullRangeDb = -1.5 + 1.5 / 20
    const makeup = new GainNode(ctx, { gain: 10 ** ((0.6 * fullRangeDb) / 20) })
    limiter.connect(makeup).connect(ctx.destination)
    input = limiter
    output = makeup
  } catch {
    broken = true
  }
  return input
}

/** Источник можно пустить через граф: свой origin (файлы Capacitor), MSE от hls.js и CDN SoundCloud и Яндекса с CORS `*` */
function graphable(url: string): boolean {
  return url.includes('.m3u8') || url.startsWith('blob:') || url.startsWith(location.origin + '/') || /^https:\/\/[^/]+\.(sndcdn\.com|storage\.yandex\.net)\//.test(url)
}

/** Цепочка элемента строится один раз: повторный createMediaElementSource бросает, отвязать элемент нельзя */
function attach(element: HTMLMediaElement): boolean {
  if (gains.has(element)) return true
  const to = graphInput()
  if (!to || !ctx) return false
  try {
    const gain = new GainNode(ctx)
    new MediaElementAudioSourceNode(ctx, { mediaElement: element }).connect(gain).connect(to)
    gains.set(element, gain)
    return true
  } catch {
    return false
  }
}

export type Pair = readonly [plain: HTMLAudioElement, graphed: HTMLAudioElement]

export function createPair(): Pair {
  const plain = new Audio()
  const graphed = new Audio()
  // без него CDN SoundCloud отдаст звук, но граф заглушит его как CORS-чужой
  graphed.crossOrigin = 'anonymous'
  plain.preload = graphed.preload = 'auto'
  return [plain, graphed]
}

/** Элемент пары под ссылку. Без Web Audio всё идёт через обычный: звук важнее усиления */
export function elementFor([plain, graphed]: Pair, url: string): HTMLAudioElement {
  if (!graphable(url) || !attach(graphed)) return plain
  // контекст мог уснуть (autoplay-политика, система в фоне); resume идемпотентен
  if (ctx?.state !== 'running') ctx?.resume().catch(() => {})
  return graphed
}

/**
 * Итоговый уровень элемента: нормализация, умноженная на затухания. В графе до MAX_BOOST через GainNode,
 * у обычного элемента потолок — единица audio.volume. Рампа 15 мс, чтобы скачок замера не щёлкал.
 */
export function setLevel(element: HTMLMediaElement, level: number) {
  const gain = gains.get(element)
  if (!gain || !ctx) {
    element.volume = Math.max(0, Math.min(1, level))
    return
  }
  element.volume = 1
  gain.gain.setTargetAtTime(Math.max(0, Math.min(MAX_BOOST, level)), ctx.currentTime, 0.015)
}

/** Отладка через CDP (gm.graphDebug): анализатор вешается на output или на усиление элемента */
export const graphDebug = () => ({ ctx, input, output, gains })
