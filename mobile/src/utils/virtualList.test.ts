import test from 'node:test'
import assert from 'node:assert/strict'
import { buildStableTrackKeys, computeVirtualWindow, setsEqual, sliceQueueForStorage } from './virtualList.ts'

test('computeVirtualWindow returns empty window for empty list', () => {
  assert.deepEqual(
    computeVirtualWindow({ scrollTop: 0, viewportHeight: 800, listOffsetTop: 200, itemCount: 0, rowHeight: 64 }),
    { start: 0, end: 0, topOffset: 0, totalHeight: 0 },
  )
})

test('computeVirtualWindow slices 4000 tracks to visible rows plus overscan', () => {
  const win = computeVirtualWindow({
    scrollTop: 0,
    viewportHeight: 800,
    listOffsetTop: 320,
    itemCount: 4000,
    rowHeight: 64,
    overscan: 6,
  })
  assert.equal(win.start, 0)
  // видимые 800 - 320 = 480px -> 8 строк + 6 overscan = 14
  assert.equal(win.end, 14)
  assert.equal(win.topOffset, 0)
  assert.equal(win.totalHeight, 4000 * 64)
})

test('computeVirtualWindow shifts window smoothly deep into 4000-item list', () => {
  const win = computeVirtualWindow({
    scrollTop: 320 + 2000 * 64,
    viewportHeight: 640,
    listOffsetTop: 320,
    itemCount: 4000,
    rowHeight: 64,
    overscan: 8,
  })
  assert.equal(win.start, 1992)
  assert.equal(win.end, 2018)
  assert.equal(win.topOffset, 1992 * 64)
  assert.equal(win.totalHeight, 256000)
})

test('buildStableTrackKeys stays independent of track index and disambiguates duplicates', () => {
  const keys = buildStableTrackKeys([
    { videoId: 'a' },
    { videoId: 'b' },
    { videoId: 'a' },
    { videoId: 'c' },
    { videoId: 'a' },
  ])
  assert.deepEqual(keys, ['a', 'b', 'a#2', 'c', 'a#3'])
})

test('sliceQueueForStorage keeps current track inside bounded window', () => {
  const queue = Array.from({ length: 4000 }, (_, i) => `t${i}`)
  const sliced = sliceQueueForStorage(queue, 2500, 200)
  assert.equal(sliced.queue.length, 200)
  assert.equal(sliced.queue[sliced.index], 't2500')

  const nearEnd = sliceQueueForStorage(queue, 3995, 200)
  assert.equal(nearEnd.queue.length, 200)
  assert.equal(nearEnd.queue[nearEnd.index], 't3995')

  const nearStart = sliceQueueForStorage(queue, 5, 200)
  assert.equal(nearStart.queue.length, 200)
  assert.equal(nearStart.queue[nearStart.index], 't5')
  assert.equal(nearStart.index, 5)
})

test('setsEqual compares string sets accurately', () => {
  assert.equal(setsEqual(new Set(['a', 'b']), new Set(['b', 'a'])), true)
  assert.equal(setsEqual(new Set(['a', 'b']), new Set(['a', 'c'])), false)
  assert.equal(setsEqual(new Set(['a']), new Set(['a', 'b'])), false)
})
