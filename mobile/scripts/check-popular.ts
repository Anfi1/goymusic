// node scripts/check-popular.ts — самопроверка молний: разбор числа прослушиваний и уровни, без сети
import assert from 'node:assert'
import { parsePlays, popularityOf } from '../src/utils/popular.ts'

assert.equal(parsePlays('1.2M plays'), 1_200_000)
assert.equal(parsePlays('816K plays'), 816_000)
assert.equal(parsePlays('12,345 plays'), 12_345)
assert.equal(parsePlays(undefined), null)

// 15 треков: молния у 3 (20%), залитая «хит» у верхней трети из них, то есть у одного
const fifteen = popularityOf(Array.from({ length: 15 }, (_, i) => (15 - i) * 1000))
assert.deepEqual(fifteen.slice(0, 4), ['hot', 'popular', 'popular', undefined])
assert.equal(fifteen.filter(Boolean).length, 3)

// большой альбом: три уровня
const big = popularityOf(Array.from({ length: 60 }, (_, i) => 60 - i))
assert.equal(big.filter(p => p === 'top').length, 4)
assert.equal(big.filter(Boolean).length, 12)

// меньше трёх чисел — молний нет
assert.deepEqual(popularityOf([5, null]), [undefined, undefined])

console.log('popular ok')
