import { spawn, type ChildProcess } from 'node:child_process'
import { lstatSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import type { NativeQueueSnapshot } from '../src/api/nativeQueueHandoff'

type LaunchResult = 'ready' | 'failed' | 'timeout'
export type NativeHandoffResult = LaunchResult | 'unavailable' | 'busy' | 'queue-too-large'
const MAX_QUEUE_BYTES = 8 * 1024 * 1024

export interface NativeHandoffPreferences {
  soundcloud: boolean
  scAccount?: string
  yandex: boolean
  volume: number
}

export function validateNativeHandoffPreferences(value: unknown): NativeHandoffPreferences | undefined {
  if (!value || typeof value !== 'object') return
  const { soundcloud, yandex, volume, scAccount } = value as Partial<NativeHandoffPreferences>
  if (typeof soundcloud !== 'boolean' || typeof yandex !== 'boolean'
    || typeof volume !== 'number' || !Number.isFinite(volume) || volume < 0 || volume > 1) return
  if (soundcloud && typeof scAccount === 'string' && /^[1-9][0-9]{0,19}$/.test(scAccount)) {
    return { soundcloud, yandex, volume, scAccount }
  }
  return { soundcloud, yandex, volume }
}

const MODE_FILE = 'player-mode.json'

export function savedNativeMode(profile: string): { scAccount?: string } | undefined {
  try {
    const path = join(profile, MODE_FILE)
    const info = lstatSync(path)
    if (!info.isFile() || info.size > 256) return
    const saved = JSON.parse(readFileSync(path, 'utf8'))
    if (saved?.mode !== 'rust') return
    const account = saved.scAccount
    return typeof account === 'string' && /^[1-9][0-9]{0,19}$/.test(account) ? { scAccount: account } : {}
  } catch {
    return
  }
}

export function savePlayerMode(profile: string, mode: 'rust' | 'electron', scAccount?: string): boolean {
  const path = join(profile, MODE_FILE)
  const temp = path + '.' + process.pid + '.tmp'
  try {
    if (mode === 'electron') {
      rmSync(path, { force: true })
    } else {
      const account = scAccount && /^[1-9][0-9]{0,19}$/.test(scAccount) ? scAccount : undefined
      writeFileSync(temp, JSON.stringify({ mode, scAccount: account }), { flag: 'wx' })
      renameSync(temp, path)
    }
    return true
  } catch {
    try { rmSync(temp, { force: true }) } catch {}
    return false
  }
}

interface NativePaths {
  executable: string
  python: string
  ffmpeg: string
  caBundle: string
}

function nativePaths(resourcesPath: string): NativePaths | null {
  const executable = join(resourcesPath, 'native', 'goymusic-native.exe')
  const pythonBin = join(resourcesPath, 'python', 'bin')
  const python = join(pythonBin, 'python.exe')
  const sitePackages = join(pythonBin, 'Lib', 'site-packages')
  const caBundle = join(sitePackages, 'certifi', 'cacert.pem')
  const decoderDir = join(sitePackages, 'imageio_ffmpeg', 'binaries')
  if ([executable, python, caBundle].some(path => !lstatSync(path, { throwIfNoEntry: false })?.isFile())
    || !lstatSync(decoderDir, { throwIfNoEntry: false })?.isDirectory()) return null
  const decoders = readdirSync(decoderDir, { withFileTypes: true })
    .filter(entry => entry.isFile() && /^ffmpeg-win-x86_64-v[0-9.]+\.exe$/.test(entry.name))
  if (decoders.length !== 1) return null
  return { executable, python, ffmpeg: join(decoderDir, decoders[0].name), caBundle }
}

export function hasNativePreview(resourcesPath: string): boolean {
  return nativePaths(resourcesPath) !== null
}

export function nativeHandoffEnv(
  parentEnv: NodeJS.ProcessEnv, paths: Omit<NativePaths, 'executable'>, preferences?: NativeHandoffPreferences,
): NodeJS.ProcessEnv {
  const env = Object.fromEntries(Object.entries(parentEnv).filter(([name]) =>
    !/^(?:GOYMUSIC_)?(?:QA(?:_|$)|RESYNC(?:_|$))/i.test(name)
    && !/^GOYMUSIC_(?:NATIVE_HANDOFF|ELECTRON_PROFILE|PYTHON|FFMPEG|CA_BUNDLE|USER_DATA|NATIVE_YANDEX_FILE|IMPORT_SC|IMPORT_YA|IMPORT_VOLUME)$/i.test(name)
  ))
  env.GOYMUSIC_NATIVE_HANDOFF = '1'
  env.GOYMUSIC_PYTHON = paths.python
  env.GOYMUSIC_FFMPEG = paths.ffmpeg
  env.GOYMUSIC_CA_BUNDLE = paths.caBundle
  if (preferences) {
    env.GOYMUSIC_IMPORT_SC = preferences.soundcloud ? '1' : '0'
    env.GOYMUSIC_IMPORT_YA = preferences.yandex ? '1' : '0'
    env.GOYMUSIC_IMPORT_VOLUME = preferences.volume.toString()
  }
  return env
}

export function waitForNativeReady(child: ChildProcess, signal: AbortSignal, timeoutMs: number): Promise<LaunchResult> {
  const stdout = child.stdout
  return new Promise(resolve => {
    let settled = false
    let output = ''
    let receivedBytes = 0
    const timer = setTimeout(() => finish('timeout'), timeoutMs)

    function finish(result: LaunchResult) {
      if (settled) return
      settled = true
      clearTimeout(timer)
      signal.removeEventListener('abort', failed)
      child.removeListener('close', failed)
      stdout?.removeListener('data', onData)
      stdout?.destroy()
      if (result === 'ready') child.unref()
      else child.kill()
      resolve(result)
    }

    function failed() {
      finish('failed')
    }

    function onData(chunk: Buffer) {
      receivedBytes += chunk.length
      if (receivedBytes > 16 * 1024) return failed()
      output += chunk.toString('utf8')
      let end = output.indexOf('\n')
      while (end !== -1) {
        const line = output.slice(0, end).replace(/\r$/, '')
        if (line === 'GOYMUSIC_NATIVE_READY' || line === 'GOYMUSIC_NATIVE_RUNNING') return finish('ready')
        output = output.slice(end + 1)
        end = output.indexOf('\n')
      }
    }

    child.on('error', failed)
    child.once('close', failed)
    stdout?.on('error', failed)
    stdout?.on('data', onData)
    signal.addEventListener('abort', failed, { once: true })
    if (signal.aborted || !stdout) failed()
  })
}

export function sendNativeQueue(child: ChildProcess, payload?: string) {
  child.stdin?.on('error', (error: NodeJS.ErrnoException) => {
    // Rust мог закрыть pipe, если у него уже есть сохраненная очередь.
    if (error.code !== 'EPIPE') child.kill()
  })
  child.stdin?.end(payload)
}

interface ElectronServices {
  profile: string
  resume?: { scAccount?: string }
  link?: string
  session: () => Promise<{ status: string, token?: string }>
}

export async function handoffHeader(
  preferences: Pick<NativeHandoffPreferences, 'soundcloud' | 'scAccount'> | undefined, services: ElectronServices, timeoutMs = 4500,
): Promise<string> {
  const account = preferences?.scAccount
  if (!preferences?.soundcloud || !account || !/^[1-9][0-9]{0,19}$/.test(account)) return ''
  let cancelTimer: (() => void) | undefined
  try {
    const reply = await Promise.race([
      services.session(),
      new Promise<undefined>(resolve => {
        const timer = setTimeout(() => resolve(undefined), timeoutMs)
        cancelTimer = () => clearTimeout(timer)
      }),
    ])
    if (reply?.status !== 'ok' || typeof reply.token !== 'string' || !/^[!-~]{1,8192}$/.test(reply.token)) return ''
    // Сеанс передается только по входному каналу дочернего процесса. Обновлением владеет Electron.
    return '@' + JSON.stringify({ account, access: reply.token }) + '\n'
  } catch {
    return ''
  } finally {
    cancelTimer?.()
  }
}

export async function launchNativePreview(
  resourcesPath: string, signal: AbortSignal, queue?: NativeQueueSnapshot, preferences?: NativeHandoffPreferences, services?: ElectronServices,
): Promise<NativeHandoffResult> {
  try {
    if (signal.aborted) return 'failed'
    const paths = nativePaths(resourcesPath)
    if (!paths) return 'unavailable'
    const payload = queue?.entries.length ? JSON.stringify(queue) : undefined
    if (payload && Buffer.byteLength(payload, 'utf8') > MAX_QUEUE_BYTES) return 'queue-too-large'
    const env = nativeHandoffEnv(process.env, paths, preferences)
    if (services) env.GOYMUSIC_ELECTRON_PROFILE = services.profile
    // При повторном запуске не перезаписываем громкость и источники из настроек Rust.
    const login = services?.resume ? { soundcloud: true, scAccount: services.resume.scAccount } : preferences
    const header = services ? await handoffHeader(login, services) : ''
    if (signal.aborted) return 'failed'
    const args = ['--quit-on-close', '--from-electron']
    const link = services?.link
    if (link?.startsWith('goymusic://') && Buffer.byteLength(link) <= 24 * 1024) args.push(link)
    const child = spawn(paths.executable, args, {
      cwd: resourcesPath,
      env,
      detached: true,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
    })
    const ready = waitForNativeReady(child, signal, 15_000)
    sendNativeQueue(child, header ? header + (payload ?? '') : payload)
    return await ready
  } catch {
    return 'failed'
  }
}
