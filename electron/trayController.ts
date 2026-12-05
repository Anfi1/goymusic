export type TrayLocale = 'en' | 'ru';

export type TrayAction = 'toggle-play' | 'prev' | 'next';

export interface TrayPlaybackState {
  isPlaying: boolean;
  hasTrack: boolean;
  title?: string;
  artist?: string;
}

export interface WindowBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface WindowConfigData {
  x?: number;
  y?: number;
  width?: number;
  height?: number;
  isMaximized?: boolean;
  closeImmediately?: boolean;
  trayLocale?: TrayLocale;
  [key: string]: unknown;
}

export interface TrayMenuItemSpec {
  type?: 'normal' | 'separator';
  label?: string;
  enabled?: boolean;
  click?: () => void;
}

export interface TrayLike {
  setToolTip(tooltip: string): void;
  setContextMenu(menu: unknown): void;
  on(event: 'click' | 'double-click', listener: () => void): void;
  destroy(): void;
}

export interface MainWindowLike {
  isDestroyed(): boolean;
  isMinimized(): boolean;
  isMaximized(): boolean;
  isVisible?: () => boolean;
  restore(): void;
  show(): void;
  focus(): void;
  hide(): void;
  getBounds(): WindowBounds;
}

export interface TrayStrings {
  open: string;
  play: string;
  pause: string;
  prev: string;
  next: string;
  quit: string;
}

export interface MainDialogStrings {
  signInTitle: string;
  pickBrowserTitle: string;
  executableFilter: string;
  pickSongsFolderTitle: string;
  importSongTitle: string;
  audioFilter: string;
  allFilesFilter: string;
}

export interface TrayControllerDeps {
  createTray: () => TrayLike;
  buildMenu: (template: TrayMenuItemSpec[]) => unknown;
  getMainWindow: () => MainWindowLike | null | undefined;
  readConfig: () => WindowConfigData;
  writeConfig: (cfg: WindowConfigData) => void;
  sendTrayAction: (action: TrayAction) => void;
  onQuitRequested: () => void;
  isQuitting: () => boolean;
  isShuttingDown: () => boolean;
  isInstallRequested: () => boolean;
  getDefaultLocale?: () => TrayLocale;
  forceQuitOnClose?: boolean;
}

export interface TrayController {
  initTray: () => TrayLike;
  destroyTray: () => void;
  getLocale: () => TrayLocale;
  setLocale: (locale: unknown) => TrayLocale;
  getCloseBehavior: () => { closeImmediately: boolean };
  setCloseBehavior: (closeImmediately: unknown) => { closeImmediately: boolean };
  setPlaybackState: (state: Partial<TrayPlaybackState> | null | undefined) => void;
  handleWindowClose: (event: { preventDefault(): void }) => 'hide' | 'close';
  showWindow: () => boolean;
  getState: () => {
    locale: TrayLocale;
    playbackState: TrayPlaybackState;
    hasTray: boolean;
  };
}

const MINIMIZED_COORD_SENTINEL = -30000;
const MAX_TOOLTIP_LENGTH = 120;

export function parseCloseImmediately(config: Record<string, unknown> | null | undefined): boolean {
  return config?.closeImmediately === true;
}

export function parseTrayLocale(
  config: Record<string, unknown> | null | undefined,
  fallbackLocale: TrayLocale = 'en'
): TrayLocale {
  if (config?.trayLocale === 'ru') return 'ru';
  if (config?.trayLocale === 'en') return 'en';
  return fallbackLocale;
}

export function isValidWindowBounds(bounds: unknown): bounds is WindowBounds {
  if (!bounds || typeof bounds !== 'object') return false;
  const candidate = bounds as Partial<WindowBounds>;
  return (
    typeof candidate.x === 'number' &&
    typeof candidate.y === 'number' &&
    typeof candidate.width === 'number' &&
    typeof candidate.height === 'number' &&
    Number.isFinite(candidate.x) &&
    Number.isFinite(candidate.y) &&
    Number.isFinite(candidate.width) &&
    Number.isFinite(candidate.height) &&
    candidate.width > 0 &&
    candidate.height > 0 &&
    candidate.x > MINIMIZED_COORD_SENTINEL &&
    candidate.y > MINIMIZED_COORD_SENTINEL
  );
}

export function saveValidWindowConfig(
  win: MainWindowLike | null | undefined,
  readConfig: () => WindowConfigData,
  writeConfig: (cfg: WindowConfigData) => void
): boolean {
  if (!win || win.isDestroyed()) return false;
  // Windows при сворачивании выставляет координаты -32000,-32000; не перезаписываем ими рабочую геометрию.
  if (win.isMinimized()) return false;
  if (win.isVisible && !win.isVisible()) return false;

  const bounds = win.getBounds();
  if (!isValidWindowBounds(bounds)) return false;

  const isMaximized = win.isMaximized();
  const prev = readConfig();
  writeConfig({ ...prev, ...bounds, isMaximized });
  return true;
}

export function showMainWindow(win: MainWindowLike | null | undefined): boolean {
  if (!win || win.isDestroyed()) return false;
  if (win.isMinimized()) win.restore();
  win.show();
  win.focus();
  return true;
}

export function getTrayTooltip(state: TrayPlaybackState): string {
  const title = state.title?.trim();
  if (!state.hasTrack || !state.isPlaying || !title) {
    return 'GoyMusic';
  }
  const full = `GoyMusic - ${title}`;
  if (full.length <= MAX_TOOLTIP_LENGTH) return full;
  return `${full.slice(0, MAX_TOOLTIP_LENGTH - 3)}...`;
}

export function getTrayStrings(locale: TrayLocale): TrayStrings {
  if (locale === 'ru') {
    return {
      open: 'Открыть GoyMusic',
      play: 'Воспроизвести',
      pause: 'Пауза',
      prev: 'Предыдущий трек',
      next: 'Следующий трек',
      quit: 'Выйти',
    };
  }
  return {
    open: 'Open GoyMusic',
    play: 'Play',
    pause: 'Pause',
    prev: 'Previous',
    next: 'Next',
    quit: 'Quit',
  };
}

export function getMainDialogStrings(locale: TrayLocale): MainDialogStrings {
  if (locale === 'ru') {
    return {
      signInTitle: 'Вход в YouTube Music',
      pickBrowserTitle: 'Выберите исполняемый файл браузера',
      executableFilter: 'Исполняемые файлы',
      pickSongsFolderTitle: 'Выберите папку для сохранения треков',
      importSongTitle: 'Выберите аудиофайл для привязки',
      audioFilter: 'Аудио',
      allFilesFilter: 'Все файлы',
    };
  }
  return {
    signInTitle: 'Sign in to YouTube Music',
    pickBrowserTitle: 'Select browser executable',
    executableFilter: 'Executable',
    pickSongsFolderTitle: 'Select folder to save tracks',
    importSongTitle: 'Select audio file to attach',
    audioFilter: 'Audio',
    allFilesFilter: 'All files',
  };
}

export function buildTrayMenuTemplate(
  locale: TrayLocale,
  state: TrayPlaybackState,
  handlers: {
    onOpen: () => void;
    onAction: (action: TrayAction) => void;
    onQuit: () => void;
  }
): TrayMenuItemSpec[] {
  const strings = getTrayStrings(locale);
  return [
    {
      label: strings.open,
      click: handlers.onOpen,
    },
    {
      label: state.isPlaying ? strings.pause : strings.play,
      enabled: state.hasTrack,
      click: () => handlers.onAction('toggle-play'),
    },
    {
      label: strings.prev,
      enabled: state.hasTrack,
      click: () => handlers.onAction('prev'),
    },
    {
      label: strings.next,
      enabled: state.hasTrack,
      click: () => handlers.onAction('next'),
    },
    { type: 'separator' },
    {
      label: strings.quit,
      click: handlers.onQuit,
    },
  ];
}

export function createTrayController(deps: TrayControllerDeps): TrayController {
  let tray: TrayLike | null = null;
  let resolvedLocale: TrayLocale | null = null;
  let playbackState: TrayPlaybackState = {
    isPlaying: false,
    hasTrack: false,
  };

  const resolveLocale = (): TrayLocale => {
    if (resolvedLocale) return resolvedLocale;
    const fallback = deps.getDefaultLocale ? deps.getDefaultLocale() : 'en';
    resolvedLocale = parseTrayLocale(deps.readConfig(), fallback);
    return resolvedLocale;
  };

  const syncTrayMenuAndTooltip = () => {
    if (!tray) return;
    const menu = deps.buildMenu(
      buildTrayMenuTemplate(resolveLocale(), playbackState, {
        onOpen: () => {
          showMainWindow(deps.getMainWindow());
        },
        onAction: (action) => {
          deps.sendTrayAction(action);
        },
        onQuit: () => {
          deps.onQuitRequested();
        },
      })
    );
    tray.setContextMenu(menu);
    tray.setToolTip(getTrayTooltip(playbackState));
  };

  return {
    initTray: () => {
      if (tray) return tray;
      tray = deps.createTray();
      const handleOpen = () => {
        showMainWindow(deps.getMainWindow());
      };
      tray.on('click', handleOpen);
      tray.on('double-click', handleOpen);
      syncTrayMenuAndTooltip();
      return tray;
    },

    destroyTray: () => {
      if (!tray) return;
      tray.destroy();
      tray = null;
    },

    getLocale: () => resolveLocale(),

    setLocale: (locale: unknown) => {
      const next: TrayLocale = locale === 'ru' ? 'ru' : 'en';
      resolvedLocale = next;
      const prev = deps.readConfig();
      if (prev.trayLocale !== next) {
        deps.writeConfig({ ...prev, trayLocale: next });
      }
      syncTrayMenuAndTooltip();
      return next;
    },

    getCloseBehavior: () => ({
      closeImmediately: parseCloseImmediately(deps.readConfig()),
    }),

    setCloseBehavior: (closeImmediately: unknown) => {
      const next = closeImmediately === true;
      const prev = deps.readConfig();
      deps.writeConfig({ ...prev, closeImmediately: next });
      return { closeImmediately: next };
    },

    setPlaybackState: (state: Partial<TrayPlaybackState> | null | undefined) => {
      playbackState = {
        isPlaying: state?.isPlaying === true,
        hasTrack: state?.hasTrack === true,
        title: typeof state?.title === 'string' ? state.title : undefined,
        artist: typeof state?.artist === 'string' ? state.artist : undefined,
      };
      syncTrayMenuAndTooltip();
    },

    handleWindowClose: (event: { preventDefault(): void }) => {
      const win = deps.getMainWindow();
      saveValidWindowConfig(win, deps.readConfig, deps.writeConfig);

      if (
        deps.isQuitting() ||
        deps.isShuttingDown() ||
        deps.isInstallRequested() ||
        deps.forceQuitOnClose
      ) {
        return 'close';
      }

      const closeImmediately = parseCloseImmediately(deps.readConfig());
      if (closeImmediately) {
        return 'close';
      }

      event.preventDefault();
      if (win && !win.isDestroyed()) {
        win.hide();
      }
      return 'hide';
    },

    showWindow: () => showMainWindow(deps.getMainWindow()),

    getState: () => ({
      locale: resolveLocale(),
      playbackState: { ...playbackState },
      hasTray: tray !== null,
    }),
  };
}
