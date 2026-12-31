import { existsSync, lstatSync, renameSync, writeFileSync, rmSync, rmdirSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import type { AppUpdater } from 'electron-updater'

const versionPattern = /^\d{1,9}\.\d{1,9}\.\d{1,9}$/

export function updateDirectory(root: string | undefined, job: string | undefined) {
  if (!root || !job || !/^update-[a-zA-Z0-9]{12}$/.test(job)) return
  const path = join(root, 'GoyMusic-Native', job)
  if (lstatSync(path, { throwIfNoEntry: false })?.isDirectory()) return path
}

export function targetVersion(requested: string | undefined, offered: string | undefined) {
  if (!offered || !versionPattern.test(offered)) return 'error'
  if (!requested) return 'available'
  if (!versionPattern.test(requested)) return 'error'
  const previous = requested.split('.').map(Number)
  for (const [i, part] of offered.split('.').map(Number).entries()) {
    if (part !== previous[i]) return part > previous[i] ? 'download' : 'available'
  }
  return 'download'
}

// Фоновая проверка могла начаться до клика. Дожидаемся ее и запрашиваем свежий манифест.
export function createUpdateDownloads(updater: AppUpdater, selected: (version: string) => void) {
  let checking: ReturnType<AppUpdater['checkForUpdates']> | undefined
  let downloading: Promise<'current' | 'downloaded'> | undefined
  let downloaded = false

  async function downloadLatest(): Promise<'current' | 'downloaded'> {
    if (checking) await checking.catch(() => null)
    const result = await updater.checkForUpdates()
    if (!result) throw new Error('No update response')
    if (!result.isUpdateAvailable) return 'current'
    const version = result.updateInfo.version
    if (!versionPattern.test(version)) throw new Error('Invalid release version')
    selected(version)
    const paths = await updater.downloadUpdate()
    if (!paths.length) throw new Error('Update download failed')
    downloaded = true
    return 'downloaded'
  }

  return {
    check() {
      if (downloading || downloaded) return Promise.resolve(null)
      return checking ??= updater.checkForUpdates().finally(() => { checking = undefined })
    },
    download() {
      if (downloaded) return Promise.resolve('downloaded' as const)
      return downloading ??= downloadLatest().finally(() => { downloading = undefined })
    },
  }
}

export function parentAlive(pid: number) {
  if (!Number.isSafeInteger(pid) || pid <= 0) return false
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    return (error as NodeJS.ErrnoException).code !== 'ESRCH'
  }
}

export function writeStatus(directory: string, value: string) {
  const temp = join(directory, 'pending')
  writeFileSync(temp, value, 'ascii')
  renameSync(temp, join(directory, 'status'))
}

// Закрытие плеера во время скачивания не означает согласие на установку.
export async function awaitInstall(directory: string, alive: () => boolean, timeout = 60_000) {
  const deadline = Date.now() + timeout
  while (alive()) {
    if (Date.now() >= deadline || !existsSync(directory)) return false
    await delay(120)
  }
  return existsSync(join(directory, 'install'))
}

export async function prepareUpdate(updater: AppUpdater, directory: string, requested: string | undefined,
  alive: () => boolean) {
  const reply = await updater.checkForUpdates()
  if (!reply) throw new Error('No update response')
  if (!reply.isUpdateAvailable) {
    writeStatus(directory, 'current')
    return false
  }
  const offered = reply.updateInfo.version
  const action = targetVersion(requested, offered)
  if (action !== 'download') {
    writeStatus(directory, action === 'available' ? 'available ' + offered : 'error')
    return false
  }
  writeStatus(directory, 'progress 0')
  let percent = 0
  updater.on('download-progress', progress => {
    const next = Math.max(0, Math.min(100, Math.floor(progress.percent)))
    if (!Number.isFinite(next) || next <= percent) return
    percent = next
    try { writeStatus(directory, 'progress ' + next) } catch { /* Плеер мог завершиться. */ }
  })
  const paths = await updater.downloadUpdate()
  if (!paths.length || !alive()) return false
  writeStatus(directory, 'ready')
  const confirmed = await awaitInstall(directory, alive)
  if (confirmed) {
    try {
      rmSync(join(directory, 'status'), { force: true })
      rmSync(join(directory, 'install'), { force: true })
      rmdirSync(directory)
    } catch { /* Очистка временной папки не должна мешать перезапуску. */ }
  }
  return confirmed
}
