// Интегральная громкость по ITU-R BS.1770-4 (K-взвешивание, блоки 400 мс, абсолютный и относительный гейты).
// Без DOM: самопроверка `node scripts/check-loudness.ts`. На реальных треках совпадает с ffmpeg (ebur128, loudnorm) в пределах 0,1 LU.

type Coeffs = [number, number, number, number, number]

// Фильтры BS.1770 заданы коэффициентами для 48 кГц; под любую частоту их пересчитываем, как libebur128
// (он же внутри ffmpeg ebur128): полка +4 дБ около 1,7 кГц и срез ниже 38 Гц
function kWeighting(rate: number): [Coeffs, Coeffs] {
  let K = Math.tan((Math.PI * 1681.974450955533) / rate)
  let Q = 0.7071752369554196
  const Vh = 10 ** (3.999843853973347 / 20)
  const Vb = Vh ** 0.4996667741545416
  let a0 = 1 + K / Q + K * K
  const shelf: Coeffs = [(Vh + (Vb * K) / Q + K * K) / a0, (2 * (K * K - Vh)) / a0, (Vh - (Vb * K) / Q + K * K) / a0,
    (2 * (K * K - 1)) / a0, (1 - K / Q + K * K) / a0]
  K = Math.tan((Math.PI * 38.13547087602444) / rate)
  Q = 0.5003270373238773
  a0 = 1 + K / Q + K * K
  return [shelf, [1, -2, 1, (2 * (K * K - 1)) / a0, (1 - K / Q + K * K) / a0]]
}

const energy = (p: number) => -0.691 + 10 * Math.log10(p)

/** Интегральная громкость в LUFS; null, если звука меньше одного блока или он тише абсолютного гейта */
export function integratedLufs(channels: Float32Array[], rate: number): number | null {
  const seg = Math.round(rate / 10)
  const n = Math.floor(channels[0].length / seg)
  if (n < 4) return null
  const [[s0, s1, s2, s3, s4], [h0, h1, h2, h3, h4]] = kWeighting(rate)
  // энергия 100-мс отрезков, суммированная по каналам: блок 400 мс с шагом 100 мс — это четыре соседних отрезка
  const power = new Float64Array(n)
  for (const x of channels) {
    let x1 = 0, x2 = 0, y1 = 0, y2 = 0, z1 = 0, z2 = 0
    for (let i = 0; i < n * seg; i++) {
      const xi = x[i]
      const y = s0 * xi + s1 * x1 + s2 * x2 - s3 * y1 - s4 * y2
      const z = h0 * y + h1 * y1 + h2 * y2 - h3 * z1 - h4 * z2
      x2 = x1; x1 = xi; y2 = y1; y1 = y; z2 = z1; z1 = z
      power[(i / seg) | 0] += z * z
    }
  }
  const blocks: number[] = []
  for (let j = 0; j + 4 <= n; j++) {
    const p = (power[j] + power[j + 1] + power[j + 2] + power[j + 3]) / (4 * seg)
    if (energy(p) > -70) blocks.push(p)
  }
  if (!blocks.length) return null
  const gate = energy(blocks.reduce((a, b) => a + b, 0) / blocks.length) - 10
  const loud = blocks.filter(p => energy(p) > gate)
  return energy(loud.reduce((a, b) => a + b, 0) / loud.length)
}

/** Нормализация как в YouTube Music: loudnessDb в его шкале (0 = -7 LUFS), цель -7 LUFS. Потолок ставит вызывающий */
export const gainFor = (loudnessDb: number | null) =>
  loudnessDb == null ? 1 : 10 ** (-loudnessDb / 20)
