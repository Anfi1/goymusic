import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { EventEmitter } from 'node:events'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import test from 'node:test'
import { savedNativeMode, savePlayerMode, handoffHeader, hasNativePreview, launchNativePreview, nativeHandoffEnv, sendNativeQueue, validateNativeHandoffPreferences, waitForNativeReady } from './nativeHandoff.ts'

test('requires the complete bundled payload and a unique Windows decoder', async () => {
  const resources = mkdtempSync(join(tmpdir(), 'goymusic-handoff-'))
  const decoder = 'python/bin/Lib/site-packages/imageio_ffmpeg/binaries'
  function create(relativePath) {
    const path = join(resources, relativePath)
    mkdirSync(dirname(path), { recursive: true })
    writeFileSync(path, '')
  }
  try {
    assert.equal(await launchNativePreview(resources, new AbortController().signal), 'unavailable')
    create('native/goymusic-native.exe')
    create('python/bin/python.exe')
    create('python/bin/Lib/site-packages/certifi/cacert.pem')
    create(`${decoder}/ffmpeg-win-x86_64-preview.exe`)
    assert.equal(hasNativePreview(resources), false)
    create(`${decoder}/ffmpeg-win-x86_64-v7.1.exe`)
    assert.equal(hasNativePreview(resources), true)
    const oversized = { entries: [{ title: 'я'.repeat(4 * 1024 * 1024) }] }
    assert.equal(await launchNativePreview(resources, new AbortController().signal, oversized), 'queue-too-large')
    create(`${decoder}/ffmpeg-win-x86_64-v8.0.exe`)
    assert.equal(hasNativePreview(resources), false)
  } finally {
    rmSync(resources, { recursive: true, force: true })
  }
})

test('strips testing and override variables from the child environment', () => {
  const env = nativeHandoffEnv({
    GOYMUSIC_QA_SCRIPT: 'fixture',
    qa_fixture: 'fixture',
    goymusic_Resync_library: 'fixture',
    RESYNC: 'fixture',
    goymusic_native_handoff: '0',
    goymusic_python: 'fixture',
    GOYMUSIC_FFMPEG: 'fixture',
    GOYMUSIC_CA_BUNDLE: 'fixture',
    GOYMUSIC_USER_DATA: 'fixture',
    goymusic_electron_profile: 'fixture',
    GOYMUSIC_IMPORT_SC: '1',
    goymusic_import_ya: '0',
    GOYMUSIC_IMPORT_VOLUME: '1',
    APPDATA: 'profile',
  }, { python: 'packaged-python', ffmpeg: 'packaged-ffmpeg', caBundle: 'packaged-ca' })

  assert.deepEqual(env, {
    APPDATA: 'profile',
    GOYMUSIC_NATIVE_HANDOFF: '1',
    GOYMUSIC_PYTHON: 'packaged-python',
    GOYMUSIC_FFMPEG: 'packaged-ffmpeg',
    GOYMUSIC_CA_BUNDLE: 'packaged-ca',
  })
})

test('passes validated source switches and normalized volume explicitly', () => {
  const preferences = validateNativeHandoffPreferences({ soundcloud: false, yandex: true, volume: 0.3 })
  const env = nativeHandoffEnv(
    { goymusic_import_volume: '1' },
    { python: 'python', ffmpeg: 'ffmpeg', caBundle: 'ca' },
    preferences,
  )
  assert.equal(env.GOYMUSIC_IMPORT_SC, '0')
  assert.equal(env.GOYMUSIC_IMPORT_YA, '1')
  assert.equal(env.GOYMUSIC_IMPORT_VOLUME, '0.3')
  assert.equal(env.goymusic_import_volume, undefined)
  assert.equal(validateNativeHandoffPreferences({ soundcloud: true, yandex: true, volume: 2 }), undefined)
  assert.equal(validateNativeHandoffPreferences({ soundcloud: true, yandex: 'true', volume: 0 }), undefined)
})

function fixtureChild(script) {
  return spawn(process.execPath, ['-e', script], { stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true })
}

test('writes the snapshot to stdin and signals EOF, including when there is no queue', async () => {
  for (const payload of ['{"entries":[{"id":1}]}', undefined]) {
    const child = spawn(process.execPath, ['-e', `
      let payload = '';
      process.stdin.setEncoding('utf8');
      process.stdin.on('data', chunk => { payload += chunk });
      process.stdin.on('end', () => {
        if (payload !== ${JSON.stringify(payload ?? '')}) process.exit(1);
        process.stdout.write('GOYMUSIC_NATIVE_READY' + String.fromCharCode(10));
        setInterval(() => {}, 1000);
      });
    `], { stdio: ['pipe', 'pipe', 'ignore'], windowsHide: true })
    try {
      const readiness = waitForNativeReady(child, new AbortController().signal, 3000)
      sendNativeQueue(child, payload)
      assert.equal(await readiness, 'ready')
    } finally {
      child.kill()
    }
  }
})

test('allows Rust to close stdin when it already has a queue', () => {
  const stdin = new EventEmitter()
  let killed = false
  stdin.end = () => stdin.emit('error', { code: 'EPIPE' })
  const child = { stdin, kill: () => { killed = true } }
  sendNativeQueue(child, '{"entries":[{"id":1}]}')
  assert.equal(killed, false)
})

test('waits for the exact readiness line even when it arrives in parts', async () => {
  const child = fixtureChild(String.raw`
    process.stdout.write('GOYMUSIC_NATIVE_READY_SUFFIX\nGOYMUSIC_NATIVE_');
    setTimeout(() => process.stdout.write('READY\r\n'), 30);
    setInterval(() => {}, 1000);
  `)
  try {
    assert.equal(await waitForNativeReady(child, new AbortController().signal, 3000), 'ready')
    assert.equal(child.killed, false)
  } finally {
    child.kill()
  }
})

test('fails if the child exits without readiness and stops launches that time out', async () => {
  const stopped = fixtureChild('process.exit(1)')
  assert.equal(await waitForNativeReady(stopped, new AbortController().signal, 3000), 'failed')
  const slow = fixtureChild(String.raw`
    process.stdout.write('GOYMUSIC_NATIVE_READY_SUFFIX\nGOYMUSIC_NATIVE_READY');
    setInterval(() => {}, 1000);
  `)
  try {
    assert.equal(await waitForNativeReady(slow, new AbortController().signal, 300), 'timeout')
    assert.equal(slow.killed, true)
  } finally {
    if (!slow.killed) slow.kill()
  }
})

test('cancels a pending launch if Electron is quitting', async () => {
  const child = fixtureChild('setInterval(() => {}, 1000)')
  const controller = new AbortController()
  const result = waitForNativeReady(child, controller.signal, 3000)
  controller.abort()
  assert.equal(await result, 'failed')
  assert.equal(child.killed, true)
})

test('shares only a verified active account via a bounded header, never via env', async () => {
  const prefs = { soundcloud: true, scAccount: '42', yandex: true, volume: 0.1 }
  const access = 'synthetic-only'
  const services = { profile: 'fixture', session: async () => ({ status: 'ok', token: access, unrelated: true }) }
  const header = await handoffHeader(validateNativeHandoffPreferences(prefs), services)
  assert.equal(header, '@' + JSON.stringify({ account: '42', access }) + '\n')
  assert.equal(JSON.stringify(nativeHandoffEnv({}, {}, prefs)).includes(access), false)
  assert.equal(await handoffHeader({ ...prefs, soundcloud: false }, services), '')
  assert.equal(await handoffHeader({ ...prefs, scAccount: '' }, services), '')
  assert.equal(await handoffHeader(prefs, { ...services, session: async () => ({ status: 'cancelled' }) }), '')
  assert.equal(await handoffHeader(prefs, { ...services, session: async () => { throw Error() } }), '')
  assert.equal(await handoffHeader(prefs, { ...services, session: () => new Promise(() => {}) }, 5), '')
})

test('remembers only Rust and a valid account id until returning to Electron', () => {
  const profile = mkdtempSync(join(tmpdir(), 'goymusic-mode-'))
  try {
    assert.equal(savedNativeMode(profile), undefined)
    assert.equal(savePlayerMode(profile, 'rust', '42'), true)
    assert.deepEqual(savedNativeMode(profile), { scAccount: '42' })
    assert.equal(savePlayerMode(profile, 'rust', 'invalid'), true)
    assert.deepEqual(savedNativeMode(profile), {})
    assert.equal(savePlayerMode(profile, 'electron'), true)
    assert.equal(savedNativeMode(profile), undefined)
    for (const text of ['{', 'null', '{"mode":"other"}', ' '.repeat(300) + '{"mode":"rust"}']) {
      writeFileSync(join(profile, 'player-mode.json'), text)
      assert.equal(savedNativeMode(profile), undefined)
    }
  } finally {
    rmSync(profile, { recursive: true, force: true })
  }
})

test('another Rust window already owns the profile, do not open Electron', async () => {
  const other = fixtureChild(String.raw`process.stdout.write('GOYMUSIC_NATIVE_RUNNING\n'); process.exitCode = 4`)
  assert.equal(await waitForNativeReady(other, new AbortController().signal, 3000), 'ready')
})
