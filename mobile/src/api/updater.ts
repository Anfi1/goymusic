import { useSyncExternalStore } from 'react'
import { App } from '@capacitor/app'
import { Capacitor, registerPlugin, type PluginListenerHandle } from '@capacitor/core'

export const RELEASES_URL = 'https://api.github.com/repos/Anfi1/goymusic/releases?per_page=100'
const RELEASES_PAGE2_URL = 'https://api.github.com/repos/Anfi1/goymusic/releases?page=2&per_page=100'
const DISMISSED_KEY = 'gm-updater-dismissed'
const FALLBACK_VERSION = '0.1.0'

export interface GitHubReleaseAsset {
  name: string
  browser_download_url: string
}

export interface GitHubRelease {
  tag_name: string
  draft?: boolean
  prerelease?: boolean
  body?: string | null
  assets?: GitHubReleaseAsset[]
}

export interface AndroidUpdateInfo {
  version: string
  tagName: string
  apkUrl: string
  fileName: string
  notes: string
}

export type UpdaterStatus =
  | 'idle'
  | 'checking'
  | 'up-to-date'
  | 'available'
  | 'downloading'
  | 'needs-permission'
  | 'error'

export interface UpdaterState {
  status: UpdaterStatus
  currentVersion: string
  update: AndroidUpdateInfo | null
  progress: number
  downloaded: number
  total: number
  error: string | null
  dismissedVersion: string | null
}

interface AppUpdaterPlugin {
  downloadAndInstall(opts: { url: string; fileName: string }): Promise<{ status: 'installing' | 'needs_permission' }>
  canRequestPackageInstalls(): Promise<{ granted: boolean }>
  installPending(opts?: { openSettings?: boolean }): Promise<{ status: 'installing' | 'needs_permission' | 'none' }>
  addListener(
    eventName: 'downloadProgress',
    listenerFunc: (data: { downloaded: number; total: number; percent: number }) => void,
  ): Promise<PluginListenerHandle>
}

const AppUpdater = registerPlugin<AppUpdaterPlugin>('AppUpdater')

function parseSemver(raw: string): [number, number, number] | null {
  const cleaned = raw.trim().replace(/^(?:android-)?v/i, '')
  const match = /^(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$/.exec(cleaned)
  if (!match) return null
  return [Number(match[1]), Number(match[2]), Number(match[3])]
}

/** Сравнивает две semver-версии (поддерживает префиксы v и android-v). */
export function compareSemver(a: string, b: string): -1 | 0 | 1 {
  const pa = parseSemver(a)
  const pb = parseSemver(b)
  if (!pa && !pb) return 0
  if (!pa) return -1
  if (!pb) return 1
  for (let i = 0; i < 3; i++) {
    if (pa[i] > pb[i]) return 1
    if (pa[i] < pb[i]) return -1
  }
  return 0
}

function hasValidAndroidApkRelease(releases: GitHubRelease[]): boolean {
  return releases.some(
    rel =>
      !rel.draft &&
      Boolean(rel.tag_name && /^android-v/i.test(rel.tag_name)) &&
      Boolean(parseSemver(rel.tag_name)) &&
      Boolean(rel.assets?.some(a => a.name?.toLowerCase().endsWith('.apk') && a.browser_download_url?.startsWith('https://'))),
  )
}

async function fetchReleasesPage(url: string, fetchImpl: typeof fetch): Promise<GitHubRelease[]> {
  const response = await fetchImpl(url, {
    headers: { Accept: 'application/vnd.github+json' },
  })
  if (!response.ok) {
    throw new Error(`HTTP ${response.status}`)
  }
  const data = (await response.json()) as GitHubRelease[]
  if (!Array.isArray(data)) {
    throw new Error('Unexpected GitHub releases response')
  }
  return data
}

/** Загружает релизы (page=1 per_page=100, при необходимости page=2) и выбирает последнее Android-обновление. */
export async function fetchLatestAndroidRelease(
  currentVersion: string,
  fetchImpl: typeof fetch = fetch,
): Promise<AndroidUpdateInfo | null> {
  const page1 = await fetchReleasesPage(RELEASES_URL, fetchImpl)
  if (hasValidAndroidApkRelease(page1)) {
    return pickLatestAndroidRelease(page1, currentVersion)
  }
  if (page1.length === 100) {
    const page2 = await fetchReleasesPage(RELEASES_PAGE2_URL, fetchImpl)
    return pickLatestAndroidRelease(page2, currentVersion)
  }
  return null
}

/** Выбирает последний не-draft релиз android-v* с .apk ассетом новее currentVersion. */
export function pickLatestAndroidRelease(
  releases: GitHubRelease[],
  currentVersion: string,
): AndroidUpdateInfo | null {
  let best: { info: AndroidUpdateInfo; version: string } | null = null

  for (const rel of releases) {
    if (rel.draft) continue
    if (!rel.tag_name || !/^android-v/i.test(rel.tag_name)) continue
    if (!parseSemver(rel.tag_name)) continue

    const apk = rel.assets?.find(
      a => a.name?.toLowerCase().endsWith('.apk') && a.browser_download_url?.startsWith('https://'),
    )
    if (!apk) continue

    const version = rel.tag_name.replace(/^android-v/i, '')
    if (!best || compareSemver(version, best.version) > 0) {
      best = {
        version,
        info: {
          version,
          tagName: rel.tag_name,
          apkUrl: apk.browser_download_url,
          fileName: apk.name,
          notes: rel.body ?? '',
        },
      }
    }
  }

  if (!best) return null
  return compareSemver(best.version, currentVersion) > 0 ? best.info : null
}

function readDismissedVersion(): string | null {
  try {
    return typeof window !== 'undefined' && typeof localStorage !== 'undefined'
      ? localStorage.getItem(DISMISSED_KEY)
      : null
  } catch {
    return null
  }
}

function writeDismissedVersion(version: string): void {
  try {
    if (typeof window !== 'undefined' && typeof localStorage !== 'undefined') {
      localStorage.setItem(DISMISSED_KEY, version)
    }
  } catch {
    // игнорируем ошибки хранилища
  }
}

let state: UpdaterState = {
  status: 'idle',
  currentVersion: FALLBACK_VERSION,
  update: null,
  progress: 0,
  downloaded: 0,
  total: 0,
  error: null,
  dismissedVersion: readDismissedVersion(),
}

const listeners = new Set<() => void>()
const subscribe = (listener: () => void) => {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

function setState(patch: Partial<UpdaterState>): void {
  state = { ...state, ...patch }
  listeners.forEach(l => l())
}

let resolvedVersion: string | null = null
let resumeListener: PluginListenerHandle | null = null

async function resolveCurrentVersion(): Promise<string> {
  if (resolvedVersion) return resolvedVersion
  try {
    if (Capacitor.isNativePlatform()) {
      const info = await App.getInfo()
      if (info.version) {
        resolvedVersion = info.version
        if (state.currentVersion !== info.version) {
          setState({ currentVersion: info.version })
        }
        return info.version
      }
    }
  } catch {
    // в web или при ошибке плагина используем версию по умолчанию
  }
  resolvedVersion = FALLBACK_VERSION
  return FALLBACK_VERSION
}

if (typeof window !== 'undefined' && Capacitor.isNativePlatform()) {
  void resolveCurrentVersion()
}

async function clearResumeListener(): Promise<void> {
  if (!resumeListener) return
  const handle = resumeListener
  resumeListener = null
  try {
    await handle.remove()
  } catch {
    // ignore
  }
}

async function ensureResumeListener(): Promise<void> {
  if (resumeListener || !Capacitor.isNativePlatform()) return
  resumeListener = await App.addListener('appStateChange', ({ isActive }) => {
    if (isActive && state.status === 'needs-permission') {
      void resumePendingInstall(false)
    }
  })
}

export function useUpdater(): UpdaterState {
  return useSyncExternalStore(subscribe, () => state)
}

export async function checkForUpdates(opts?: { silent?: boolean }): Promise<AndroidUpdateInfo | null> {
  if (state.status === 'checking' || state.status === 'downloading') {
    return state.update
  }

  const silent = Boolean(opts?.silent)
  setState({ status: 'checking', error: null })

  try {
    const currentVersion = await resolveCurrentVersion()
    const update = await fetchLatestAndroidRelease(currentVersion)
    if (update) {
      setState({
        status: 'available',
        currentVersion,
        update,
        progress: 0,
        downloaded: 0,
        total: 0,
        error: null,
      })
      return update
    }
    setState({
      status: 'up-to-date',
      currentVersion,
      update: null,
      error: null,
    })
    return null
  } catch (err) {
    if (silent) {
      setState({ status: 'idle', error: null })
    } else {
      setState({
        status: 'error',
        error: err instanceof Error ? err.message : String(err),
      })
    }
    return null
  }
}

export async function installUpdate(): Promise<void> {
  const update = state.update
  if (!update || state.status === 'downloading') return

  if (!Capacitor.isNativePlatform()) {
    window.open(update.apkUrl, '_blank', 'noopener')
    return
  }

  setState({
    status: 'downloading',
    progress: 0,
    downloaded: 0,
    total: 0,
    error: null,
  })

  let progressHandle: PluginListenerHandle | null = null
  try {
    progressHandle = await AppUpdater.addListener('downloadProgress', data => {
      setState({
        downloaded: data.downloaded,
        total: data.total,
        progress: data.percent,
      })
    })

    const res = await AppUpdater.downloadAndInstall({
      url: update.apkUrl,
      fileName: update.fileName,
    })

    if (res.status === 'needs_permission') {
      await ensureResumeListener()
      setState({ status: 'needs-permission', progress: 100 })
    } else {
      await clearResumeListener()
      setState({ status: 'available', progress: 100 })
    }
  } catch (err) {
    setState({
      status: 'error',
      error: err instanceof Error ? err.message : String(err),
    })
  } finally {
    if (progressHandle) {
      try {
        await progressHandle.remove()
      } catch {
        // ignore
      }
    }
  }
}

export async function resumePendingInstall(openSettingsIfNeeded = true): Promise<void> {
  if (!Capacitor.isNativePlatform()) return

  try {
    const res = await AppUpdater.installPending({ openSettings: openSettingsIfNeeded })
    if (res.status === 'installing') {
      await clearResumeListener()
      setState({ status: 'available', error: null })
    } else if (res.status === 'needs_permission') {
      await ensureResumeListener()
      setState({ status: 'needs-permission', error: null })
    } else {
      await clearResumeListener()
      if (openSettingsIfNeeded && state.update) {
        await installUpdate()
      } else {
        setState({ status: state.update ? 'available' : 'idle', error: null })
      }
    }
  } catch (err) {
    setState({
      status: 'error',
      error: err instanceof Error ? err.message : String(err),
    })
  }
}

export function dismissUpdate(): void {
  const version = state.update?.version
  if (!version) return
  writeDismissedVersion(version)
  setState({ dismissedVersion: version })
}
