/// <reference types="vite/client" />

declare module "*.module.css" {
  const classes: { [key: string]: string };
  export default classes;
}

interface Window {
  bridge: {
    ping: () => Promise<string>;
    pyCall: (command: string, args?: any) => Promise<any>;
    pyCancel: (callId: string) => Promise<void>;
    onPyEvent: (callback: (event: any) => void) => () => void;
    openExternal: (url: string) => Promise<void>;
    authStart: () => Promise<any>;
    scLogin: () => Promise<import('../electron/scLikes').ScLoginResult>;
    scLogout: () => Promise<{ status: 'ok' }>;
    scLike: (
      payload: import('../electron/scLikes').ScLikeRequest
    ) => Promise<import('../electron/scLikes').ScLikeResult>;
    scRefresh: (
      payload?: import('../electron/scLikes').ScRefreshRequest
    ) => Promise<import('../electron/scLikes').ScRefreshResult>;
    scSetTokens: (
      payload: import('../electron/scLikes').ScSetTokensRequest
    ) => Promise<import('../electron/scLikes').ScSetTokensResult>;
    winMinimize: () => void;
    winMaximize: () => void;
    winFullscreen: () => void;
    winClose: () => void;
    getCloseBehavior: () => Promise<{ closeImmediately: boolean }>;
    setCloseBehavior: (closeImmediately: boolean) => Promise<{ closeImmediately: boolean }>;
    setTrayLocale: (locale: 'en' | 'ru') => void;
    setTrayPlaybackState: (state: {
      isPlaying: boolean;
      hasTrack: boolean;
      title?: string;
      artist?: string;
    }) => void;
    onTrayAction: (callback: (action: 'toggle-play' | 'prev' | 'next') => void) => () => void;
    quitApp: () => void;
    hasNativePreview: () => Promise<boolean>;
    launchNativePreview: (
      queue?: import('./api/nativeQueueHandoff').NativeQueueSnapshot,
      settings?: import('../electron/nativeHandoff').NativeHandoffPreferences,
    ) => Promise<import('../electron/nativeHandoff').NativeHandoffResult>;
    setInterfaceScale: (percent: import('./utils/interfaceScale').InterfaceScale) => void;
    winGetBounds: () => Promise<import('../electron/scLikes').Rect | null>;
    onWindowState: (callback: (state: { isMaximized: boolean, isFullScreen: boolean }) => void) => () => void;
    onFocusChanged: (callback: (focused: boolean) => void) => () => void;
    setRPC: (data: {
      title: string;
      artist: string;
      isPlaying: boolean;
      thumbUrl?: string;
      duration?: number;
      currentTime?: number;
    }) => void;
    clearRPC: () => void;
    openLogs: () => Promise<void>;
    clearCache: () => Promise<any>;
    getSongsPath: () => Promise<string>;
    setSongsPath: (path: string) => Promise<any>;
    songFileExists: (filename: string) => Promise<boolean>;
    getSongFileUrl: (filename: string) => Promise<string>;
    openSongsFolder: (filename?: string) => Promise<any>;
    pickSongsFolder: () => Promise<string | null>;
    deleteSongFile: (filename: string) => Promise<any>;
    importSongFile: (filePrefix?: string) => Promise<any>;
    listSongFiles: () => Promise<string[]>;
    readOverridesManifest: () => Promise<unknown>;
    writeOverridesManifest: (data: unknown) => Promise<void>;
    getScProfileDir: () => Promise<string>;
    pickScBrowser: () => Promise<string | null>;
    getAppVersion: () => Promise<string>;
    checkForUpdates: () => Promise<import('./api/updateStore').UpdateCheckResponse>;
    downloadUpdate: () => Promise<void>;
    installUpdate: () => Promise<void>;
    onUpdateAvailable: (callback: (info: { version: string; releaseNotes?: any }) => void) => () => void;
    onUpdateNotAvailable: (callback: (info: { version: string }) => void) => () => void;
    onUpdateProgress: (callback: (progress: { percent: number; speed: number; transferred: number; total: number }) => void) => () => void;
    onUpdateDownloaded: (callback: () => void) => () => void;
    onUpdateError: (callback: (err: { message: string }) => void) => () => void;
    onDeepLink: (callback: (url: string) => void) => () => void;
  }
}
