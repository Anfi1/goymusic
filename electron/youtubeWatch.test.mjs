import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, rmSync, readFileSync, writeFileSync, existsSync } from 'node:fs'
import { createHash } from 'node:crypto'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { refreshWatchScope } from './youtubeWatch.ts'

test('only permissions for shared cookies at the actual watch URL survive', async t => {
  const root = mkdtempSync(join(tmpdir(), 'goymusic-watch-'))
  t.after(() => rmSync(root, { force: true, recursive: true }))
  const file = join(root, 'youtube-watch-scope.json')
  writeFileSync(join(root, 'browser.json'), '{}')
  const shared = { domain: '.youtube.com', hostOnly: false, value: 'sample', name: 'allowed', expirationDate: 123 }
  let query
  await refreshWatchScope(root, () => ({ get: async filter => {
    query = filter
    return [shared, { ...shared, hostOnly: true, name: 'single' },
      { ...shared, domain: 'other.invalid', name: 'other' }, { ...shared, name: '__Host-test' }]
  } }))
  assert.deepEqual(query, { url: 'https://www.youtube.com/watch' })
  const digest = createHash('sha256').update('allowed=sample').digest('hex')
  assert.deepEqual(JSON.parse(readFileSync(file, 'utf8')), { [digest]: 123 })
  await refreshWatchScope(root, () => { throw new Error('not available') })
  assert.equal(existsSync(file), false)
})
