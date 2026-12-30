import test from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { mkdtempSync, mkdirSync, rmSync, readFileSync, writeFileSync, existsSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { awaitInstall, prepareUpdate, updateDirectory, parentAlive } from './nativeUpdate.ts'

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'goymusic-update-'))
  t.after(() => rmSync(root, { force: true, recursive: true }))
  const name = 'update-123456abcdef'
  const dir = join(root, 'GoyMusic-Native', name)
  mkdirSync(dir, { recursive: true })
  const updater = new EventEmitter()
  updater.checkForUpdates = async () => ({ isUpdateAvailable: true, updateInfo: { version: '7.1.46' } })
  updater.downloadUpdate = async () => assert.fail('Unexpected download')
  return { root, name, dir, updater, status: () => readFileSync(join(dir, 'status'), 'ascii') }
}

test('only an existing single-use directory under the native profile is allowed', t => {
  const { root, name, dir } = fixture(t)
  assert.equal(updateDirectory(root, name), dir)
  for (const bad of [undefined, '../' + name, dir, name + '/test', 'update-XXXXXXXXXXXX']) {
    assert.equal(updateDirectory(root, bad), undefined)
  }
  assert.equal(parentAlive(process.pid), true)
  assert.equal(parentAlive(0), false)
})

test('check, current version and changed offer never trigger installation', async t => {
  const { updater, dir, status } = fixture(t)
  for (const requested of [undefined, '7.1.45']) {
    assert.equal(await prepareUpdate(updater, dir, requested, () => true), false)
    assert.equal(status(), 'available 7.1.46')
  }
  updater.checkForUpdates = async () => ({ isUpdateAvailable: false })
  assert.equal(await prepareUpdate(updater, dir, '7.1.46', () => true), false)
  assert.equal(status(), 'current')
})

test('failed download never signals ready', async t => {
  const { updater, dir, status } = fixture(t)
  updater.downloadUpdate = async () => {
    updater.emit('download-progress', { percent: 13.5 })
    throw new Error('test failure')
  }
  await assert.rejects(prepareUpdate(updater, dir, '7.1.46', () => true))
  assert.equal(status(), 'progress 13')
})

test('a normal exit or a timeout is not install approval', async t => {
  const { dir } = fixture(t)
  assert.equal(await awaitInstall(dir, () => false), false)
  writeFileSync(join(dir, 'install'), '')
  assert.equal(await awaitInstall(dir, () => true, 0), false)
})

test('waits for verified download, consent and exit before installing', async t => {
  const { updater, dir, status } = fixture(t)
  updater.downloadUpdate = async () => {
    updater.emit('download-progress', { percent: 100 })
    assert.equal(status(), 'progress 100')
    return ['verified']
  }
  let alive = true
  const result = prepareUpdate(updater, dir, '7.1.46', () => alive)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(status(), 'ready')
  writeFileSync(join(dir, 'install'), '')
  alive = false
  assert.equal(await result, true)
  assert.equal(existsSync(dir), false)
})
