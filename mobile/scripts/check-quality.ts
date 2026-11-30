// node scripts/check-quality.ts — самопроверка выбора качества потока по настройке и сети
import assert from 'node:assert'
import { effectiveQuality } from '../src/api/quality.ts'

assert.equal(effectiveQuality('auto'), 'high', 'без Network Information API сеть быстрая')
assert.equal(effectiveQuality('auto', {}), 'high')
for (const effectiveType of ['slow-2g', '2g', '3g']) assert.equal(effectiveQuality('auto', { effectiveType }), 'low', effectiveType)
assert.equal(effectiveQuality('auto', { effectiveType: '4g' }), 'high')
assert.equal(effectiveQuality('auto', { effectiveType: '4g', saveData: true }), 'low', 'экономия трафика')
assert.equal(effectiveQuality('high', { effectiveType: '2g', saveData: true }), 'high', 'ручная настройка сильнее сети')
assert.equal(effectiveQuality('low', { effectiveType: '4g' }), 'low')
console.log('quality ok')
