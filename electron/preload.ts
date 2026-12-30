import { contextBridge, ipcRenderer, webFrame } from 'electron'
import { isInterfaceScale } from '../src/utils/interfaceScale'
import type { ScLikeRequest, ScRefreshRequest, ScSetTokensRequest } from './scLikes'
import type { NativeQueueSnapshot } from '../src/api/nativeQueueHandoff'
import type { NativeHandoffPreferences } from './nativeHandoff'

contextBridge.exposeInMainWorld('bridge', {
  ping: () => ipcRenderer.invoke('ping'),
  pyCall: (command: string, args?: any) => ipcRenderer.invoke('py:call', command, args),
  pyCancel: (callId: string) => ipcRenderer.invoke('py:cancel', callId),
  onPyEvent: (callback: (msg: any) => void) => {
    const listener = (_e: any, msg: any) => callback(msg);
    ipcRenderer.on('py:event', listener);
    return () => ipcRenderer.removeListener('py:event', listener);
  },
  openExternal: (url: string) => ipcRenderer.invoke('open-external', url),
  authStart: () => ipcRenderer.invoke('auth:start'),
  scLogin: () => ipcRenderer.invoke('sc:login'),
  scLogout: () => ipcRenderer.invoke('sc:logout'),
  scLike: (payload: ScLikeRequest) => ipcRenderer.invoke('sc:like', payload),
  scRefresh: (payload?: ScRefreshRequest) => ipcRenderer.invoke('sc:refresh', payload),
  scSetTokens: (payload: ScSetTokensRequest) => ipcRenderer.invoke('sc:set-tokens', payload),
  winMinimize: () => ipcRenderer.send('win:minimize'),
  winMaximize: () => ipcRenderer.send('win:maximize'),
  winFullscreen: () => ipcRenderer.send('win:fullscreen'),
  winClose: () => ipcRenderer.send('win:close'),
  getCloseBehavior: () => ipcRenderer.invoke('win:get-close-behavior'),
  setCloseBehavior: (closeImmediately: boolean) => ipcRenderer.invoke('win:set-close-behavior', closeImmediately),
  setTrayLocale: (locale: 'en' | 'ru') => ipcRenderer.send('tray:set-locale', locale),
  setTrayPlaybackState: (state: { isPlaying: boolean; hasTrack: boolean; title?: string; artist?: string }) =>
    ipcRenderer.send('tray:set-playback-state', state),
  onTrayAction: (callback: (action: 'toggle-play' | 'prev' | 'next') => void) => {
    const listener = (_e: any, action: 'toggle-play' | 'prev' | 'next') => callback(action);
    ipcRenderer.on('tray:action', listener);
    return () => ipcRenderer.removeListener('tray:action', listener);
  },
  quitApp: () => ipcRenderer.send('app:quit'),
  hasNativePreview: () => ipcRenderer.invoke('native:available'),
  launchNativePreview: (queue?: NativeQueueSnapshot, settings?: NativeHandoffPreferences) =>
    ipcRenderer.invoke('native:launch', queue, settings),
  winSetBackgroundMaterial: (material: 'mica' | 'acrylic') => ipcRenderer.send('win:set-background-material', material),
  setInterfaceScale: (percent: number) => {
    if (isInterfaceScale(percent)) webFrame.setZoomFactor(percent / 100)
  },
  winGetBounds: () => ipcRenderer.invoke('win:get-bounds'),
  onWindowState: (callback: (state: { isMaximized: boolean, isFullScreen: boolean }) => void) => {
    const listener = (e: any, state: any) => callback(state);
    ipcRenderer.on('win:state-changed', listener);
    return () => ipcRenderer.removeListener('win:state-changed', listener);
  },
  onFocusChanged: (callback: (focused: boolean) => void) => {
    const listener = (e: any, focused: boolean) => callback(focused);
    ipcRenderer.on('win:focus-changed', listener);
    return () => ipcRenderer.removeListener('win:focus-changed', listener);
  },
  setRPC: (data: any) => ipcRenderer.send('rpc:set', data),
  clearRPC: () => ipcRenderer.send('rpc:clear'),
  openLogs: () => ipcRenderer.invoke('open-logs'),
  clearCache: () => ipcRenderer.invoke('app:clear-cache'),
  getSongsPath: () => ipcRenderer.invoke('songs:get-path'),
  setSongsPath: (path: string) => ipcRenderer.invoke('songs:set-path', path),
  songFileExists: (filename: string) => ipcRenderer.invoke('songs:file-exists', filename),
  getSongFileUrl: (filename: string) => ipcRenderer.invoke('songs:get-file-url', filename),
  openSongsFolder: (filename?: string) => ipcRenderer.invoke('songs:open-folder', filename),
  pickSongsFolder: () => ipcRenderer.invoke('songs:pick-folder'),
  deleteSongFile: (filename: string) => ipcRenderer.invoke('songs:delete-file', filename),
  importSongFile: (filePrefix?: string) => ipcRenderer.invoke('songs:import-file', filePrefix),
  listSongFiles: () => ipcRenderer.invoke('songs:list-files'),
  readOverridesManifest: () => ipcRenderer.invoke('songs:read-manifest'),
  writeOverridesManifest: (data: unknown) => ipcRenderer.invoke('songs:write-manifest', data),
  getScProfileDir: () => ipcRenderer.invoke('sc:profile-path'),
  pickScBrowser: () => ipcRenderer.invoke('sc:pick-browser'),

  onDeepLink: (callback: (url: string) => void) => {
    const listener = (_e: any, url: string) => callback(url);
    ipcRenderer.on('deep-link', listener);
    return () => ipcRenderer.removeListener('deep-link', listener);
  },

  // Auto-updater
  getAppVersion: () => ipcRenderer.invoke('app:get-version'),
  checkForUpdates: () => ipcRenderer.invoke('update:check'),
  downloadUpdate: () => ipcRenderer.invoke('update:download'),
  installUpdate: () => ipcRenderer.invoke('update:install'),
  onUpdateAvailable: (callback: (info: any) => void) => {
    const listener = (_e: any, info: any) => callback(info);
    ipcRenderer.on('update:available', listener);
    return () => ipcRenderer.removeListener('update:available', listener);
  },
  onUpdateNotAvailable: (callback: (info: any) => void) => {
    const listener = (_e: any, info: any) => callback(info);
    ipcRenderer.on('update:not-available', listener);
    return () => ipcRenderer.removeListener('update:not-available', listener);
  },
  onUpdateProgress: (callback: (progress: any) => void) => {
    const listener = (_e: any, progress: any) => callback(progress);
    ipcRenderer.on('update:progress', listener);
    return () => ipcRenderer.removeListener('update:progress', listener);
  },
  onUpdateDownloaded: (callback: () => void) => {
    const listener = () => callback();
    ipcRenderer.on('update:downloaded', listener);
    return () => ipcRenderer.removeListener('update:downloaded', listener);
  },
  onUpdateError: (callback: (err: any) => void) => {
    const listener = (_e: any, err: any) => callback(err);
    ipcRenderer.on('update:error', listener);
    return () => ipcRenderer.removeListener('update:error', listener);
  },
})
