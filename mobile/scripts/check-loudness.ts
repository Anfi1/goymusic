// node scripts/check-loudness.ts — самопроверка BS.1770 на синтетике, без сети и файлов.
// Эталоны из самой рекомендации: синус 997 Гц с пиком 0 dBFS в одном канале даёт -3,01 LUFS, в двух 0.
import assert from 'node:assert'
import { gainFor, integratedLufs } from '../src/api/loudness.ts'

const sine = (amp: number, seconds: number, rate: number) =>
  Float32Array.from({ length: seconds * rate }, (_, i) => amp * Math.sin((2 * Math.PI * 997 * i) / rate))
const near = (got: number | null, want: number, tol = 0.1) => assert.ok(got != null && Math.abs(got - want) < tol, `${got} vs ${want}`)

for (const rate of [44100, 48000]) {
  const tone = sine(0.1, 10, rate)
  near(integratedLufs([tone, tone], rate), -20)
  near(integratedLufs([tone], rate), -23.01)
  // тишина вокруг тона отсекается гейтами; остаются только блоки на стыке, они тянут вниз на доли децибела
  const padded = new Float32Array(tone.length * 3)
  padded.set(tone, tone.length)
  near(integratedLufs([padded, padded], rate), -20, 0.2)
}
assert.equal(integratedLufs([new Float32Array(44100)], 44100), null, 'тишина без громкости')
assert.equal(integratedLufs([sine(0.1, 0.2, 44100)], 44100), null, 'короче одного блока')
assert.equal(gainFor(0), 1, 'цель YouTube Music: 0 дБ шкалы без изменений')
near(gainFor(6), 0.501, 0.001)
assert.equal(gainFor(null), 1)
console.log('loudness ok')
