import { describe, expect, it, vi } from 'vitest';
import {
  buildTrayMenuTemplate,
  createTrayController,
  getMainDialogStrings,
  getTrayStrings,
  getTrayTooltip,
  isValidWindowBounds,
  parseCloseImmediately,
  parseTrayLocale,
  saveValidWindowConfig,
  showMainWindow,
  type MainWindowLike,
  type TrayAction,
  type TrayLike,
  type TrayLocale,
  type TrayMenuItemSpec,
  type WindowBounds,
  type WindowConfigData,
} from '../../electron/trayController';

interface MockTray extends TrayLike {
  tooltips: string[];
  menus: TrayMenuItemSpec[][];
  destroyedCount: number;
  emit: (event: 'click' | 'double-click') => void;
}

function createMockTray(): MockTray {
  const listeners = new Map<'click' | 'double-click', Array<() => void>>();
  const tray: MockTray = {
    tooltips: [],
    menus: [],
    destroyedCount: 0,
    setToolTip: (tooltip: string) => {
      tray.tooltips.push(tooltip);
    },
    setContextMenu: (menu: unknown) => {
      tray.menus.push(menu as TrayMenuItemSpec[]);
    },
    on: (event: 'click' | 'double-click', listener: () => void) => {
      const list = listeners.get(event) ?? [];
      list.push(listener);
      listeners.set(event, list);
    },
    destroy: () => {
      tray.destroyedCount += 1;
    },
    emit: (event: 'click' | 'double-click') => {
      for (const fn of listeners.get(event) ?? []) {
        fn();
      }
    },
  };
  return tray;
}

interface MockMainWindow extends MainWindowLike {
  destroyed: boolean;
  minimized: boolean;
  maximized: boolean;
  visible: boolean;
  bounds: WindowBounds;
  restoreCount: number;
  showCount: number;
  focusCount: number;
  hideCount: number;
}

function createMockMainWindow(overrides: Partial<MockMainWindow> = {}): MockMainWindow {
  const win: MockMainWindow = {
    destroyed: false,
    minimized: false,
    maximized: false,
    visible: true,
    bounds: { x: 100, y: 120, width: 1280, height: 800 },
    restoreCount: 0,
    showCount: 0,
    focusCount: 0,
    focus: () => {
      win.focusCount += 1;
    },
    hideCount: 0,
    isDestroyed: () => win.destroyed,
    isMinimized: () => win.minimized,
    isMaximized: () => win.maximized,
    isVisible: () => win.visible,
    restore: () => {
      win.minimized = false;
      win.restoreCount += 1;
    },
    show: () => {
      win.visible = true;
      win.showCount += 1;
    },
    hide: () => {
      win.visible = false;
      win.hideCount += 1;
    },
    getBounds: () => win.bounds,
    ...overrides,
  };
  return win;
}

function createHarness(options: {
  initialConfig?: WindowConfigData;
  window?: MockMainWindow | null;
  defaultLocale?: TrayLocale;
  forceQuitOnClose?: boolean;
} = {}) {
  let config: WindowConfigData = { ...(options.initialConfig ?? {}) };
  let writeCount = 0;
  let trayInstance: MockTray | null = null;
  let quitting = false;
  let shuttingDown = false;
  let installRequested = false;
  let quitRequestedCount = 0;
  const actions: TrayAction[] = [];
  const win = options.window === undefined ? createMockMainWindow() : options.window;

  const controller = createTrayController({
    createTray: () => {
      trayInstance = createMockTray();
      return trayInstance;
    },
    buildMenu: (template) => template,
    getMainWindow: () => win,
    readConfig: () => ({ ...config }),
    writeConfig: (next) => {
      config = { ...next };
      writeCount += 1;
    },
    sendTrayAction: (action) => {
      actions.push(action);
    },
    onQuitRequested: () => {
      quitRequestedCount += 1;
      quitting = true;
    },
    isQuitting: () => quitting,
    isShuttingDown: () => shuttingDown,
    isInstallRequested: () => installRequested,
    getDefaultLocale: () => options.defaultLocale ?? 'en',
    forceQuitOnClose: options.forceQuitOnClose,
  });

  return {
    controller,
    win,
    actions,
    getTray: () => trayInstance,
    getConfig: () => config,
    getWriteCount: () => writeCount,
    getQuitRequestedCount: () => quitRequestedCount,
    setQuitting: (val: boolean) => {
      quitting = val;
    },
    setShuttingDown: (val: boolean) => {
      shuttingDown = val;
    },
    setInstallRequested: (val: boolean) => {
      installRequested = val;
    },
  };
}

describe('trayController pure helpers', () => {
  it('parses closeImmediately with default false for absent or non-boolean values', () => {
    expect(parseCloseImmediately(undefined)).toBe(false);
    expect(parseCloseImmediately(null)).toBe(false);
    expect(parseCloseImmediately({})).toBe(false);
    expect(parseCloseImmediately({ closeImmediately: 'true' })).toBe(false);
    expect(parseCloseImmediately({ closeImmediately: 1 })).toBe(false);
    expect(parseCloseImmediately({ closeImmediately: false })).toBe(false);
    expect(parseCloseImmediately({ closeImmediately: true })).toBe(true);
  });

  it('parses trayLocale with fallback support', () => {
    expect(parseTrayLocale(undefined)).toBe('en');
    expect(parseTrayLocale({}, 'ru')).toBe('ru');
    expect(parseTrayLocale({ trayLocale: 'de' }, 'ru')).toBe('ru');
    expect(parseTrayLocale({ trayLocale: 'en' }, 'ru')).toBe('en');
    expect(parseTrayLocale({ trayLocale: 'ru' }, 'en')).toBe('ru');
  });

  it('validates window bounds and rejects Windows minimized -32000 sentinel', () => {
    expect(isValidWindowBounds({ x: 100, y: 120, width: 1024, height: 700 })).toBe(true);
    expect(isValidWindowBounds({ x: -1920, y: 0, width: 1280, height: 720 })).toBe(true);
    expect(isValidWindowBounds({ x: -32000, y: -32000, width: 160, height: 28 })).toBe(false);
    expect(isValidWindowBounds({ x: 0, y: 0, width: 0, height: 700 })).toBe(false);
    expect(isValidWindowBounds({ x: Number.NaN, y: 0, width: 1024, height: 700 })).toBe(false);
    expect(isValidWindowBounds(null)).toBe(false);
  });

  it('ignores minimized or invalid bounds when saving window config and preserves existing keys', () => {
    let stored: WindowConfigData = {
      x: 50,
      y: 60,
      width: 1100,
      height: 750,
      isMaximized: false,
      closeImmediately: false,
      songsPath: 'D:/Music',
    };
    const read = () => ({ ...stored });
    const write = (cfg: WindowConfigData) => {
      stored = { ...cfg };
    };

    const minimizedWin = createMockMainWindow({
      minimized: true,
      bounds: { x: -32000, y: -32000, width: 160, height: 28 },
    });
    expect(saveValidWindowConfig(minimizedWin, read, write)).toBe(false);
    expect(stored.x).toBe(50);

    const hiddenWin = createMockMainWindow({ visible: false });
    expect(saveValidWindowConfig(hiddenWin, read, write)).toBe(false);

    const normalWin = createMockMainWindow({
      maximized: true,
      bounds: { x: 0, y: 0, width: 1920, height: 1040 },
    });
    expect(saveValidWindowConfig(normalWin, read, write)).toBe(true);
    expect(stored).toEqual({
      x: 0,
      y: 0,
      width: 1920,
      height: 1040,
      isMaximized: true,
      closeImmediately: false,
      songsPath: 'D:/Music',
    });
  });

  it('restores minimized window, shows, and focuses via showMainWindow', () => {
    expect(showMainWindow(null)).toBe(false);
    expect(showMainWindow(createMockMainWindow({ destroyed: true }))).toBe(false);

    const minWin = createMockMainWindow({ minimized: true, visible: false });
    expect(showMainWindow(minWin)).toBe(true);
    expect(minWin.restoreCount).toBe(1);
    expect(minWin.showCount).toBe(1);
    expect(minWin.focusCount).toBe(1);
    expect(minWin.visible).toBe(true);

    const maxHiddenWin = createMockMainWindow({ minimized: false, maximized: true, visible: false });
    expect(showMainWindow(maxHiddenWin)).toBe(true);
    expect(maxHiddenWin.restoreCount).toBe(0);
    expect(maxHiddenWin.maximized).toBe(true);
    expect(maxHiddenWin.showCount).toBe(1);
    expect(maxHiddenWin.focusCount).toBe(1);
  });

  it('formats tray tooltip safely without em dash and truncates long titles', () => {
    expect(getTrayTooltip({ isPlaying: false, hasTrack: false })).toBe('GoyMusic');
    expect(getTrayTooltip({ isPlaying: false, hasTrack: true, title: 'Paused Song' })).toBe('GoyMusic');
    expect(getTrayTooltip({ isPlaying: true, hasTrack: true, title: '  Track Name  ' })).toBe(
      'GoyMusic - Track Name'
    );
    const longTitle = 'A'.repeat(150);
    const tooltip = getTrayTooltip({ isPlaying: true, hasTrack: true, title: longTitle });
    expect(tooltip.length).toBeLessThanOrEqual(120);
    expect(tooltip.startsWith('GoyMusic - ')).toBe(true);
    expect(tooltip.endsWith('...')).toBe(true);
  });

  it('contains no forbidden characters (yo, em dash, middle dot) in any tray or dialog copy', () => {
    const forbidden = /[ёЁ\u2014\u00b7]/;
    for (const locale of ['en', 'ru'] as const) {
      for (const value of Object.values(getTrayStrings(locale))) {
        expect(value).not.toMatch(forbidden);
      }
      for (const value of Object.values(getMainDialogStrings(locale))) {
        expect(value).not.toMatch(forbidden);
      }
    }
  });
});

describe('createTrayController', () => {
  it('hides window to tray on close by default and saves valid window config', () => {
    const h = createHarness();
    h.controller.initTray();

    const preventDefault = vi.fn();
    const outcome = h.controller.handleWindowClose({ preventDefault });

    expect(outcome).toBe('hide');
    expect(preventDefault).toHaveBeenCalledTimes(1);
    expect(h.win?.hideCount).toBe(1);
    expect(h.win?.visible).toBe(false);
    expect(h.getConfig()).toMatchObject({
      x: 100,
      y: 120,
      width: 1280,
      height: 800,
      isMaximized: false,
    });
  });

  it('allows close when closeImmediately is persisted true and switches back when set false', () => {
    const h = createHarness();
    expect(h.controller.getCloseBehavior()).toEqual({ closeImmediately: false });

    expect(h.controller.setCloseBehavior(true)).toEqual({ closeImmediately: true });
    expect(h.getConfig().closeImmediately).toBe(true);
    expect(h.controller.getCloseBehavior()).toEqual({ closeImmediately: true });

    const preventDefault1 = vi.fn();
    expect(h.controller.handleWindowClose({ preventDefault: preventDefault1 })).toBe('close');
    expect(preventDefault1).not.toHaveBeenCalled();
    expect(h.win?.hideCount).toBe(0);

    expect(h.controller.setCloseBehavior(false)).toEqual({ closeImmediately: false });
    const preventDefault2 = vi.fn();
    expect(h.controller.handleWindowClose({ preventDefault: preventDefault2 })).toBe('hide');
    expect(preventDefault2).toHaveBeenCalledTimes(1);
    expect(h.win?.hideCount).toBe(1);
  });

  it('bypasses hide when quitting, shutting down, installing update, or forceQuitOnClose is set', () => {
    const h1 = createHarness();
    h1.setQuitting(true);
    const p1 = vi.fn();
    expect(h1.controller.handleWindowClose({ preventDefault: p1 })).toBe('close');
    expect(p1).not.toHaveBeenCalled();

    const h2 = createHarness();
    h2.setShuttingDown(true);
    const p2 = vi.fn();
    expect(h2.controller.handleWindowClose({ preventDefault: p2 })).toBe('close');
    expect(p2).not.toHaveBeenCalled();

    const h3 = createHarness();
    h3.setInstallRequested(true);
    const p3 = vi.fn();
    expect(h3.controller.handleWindowClose({ preventDefault: p3 })).toBe('close');
    expect(p3).not.toHaveBeenCalled();

    const h4 = createHarness({ forceQuitOnClose: true });
    const p4 = vi.fn();
    expect(h4.controller.handleWindowClose({ preventDefault: p4 })).toBe('close');
    expect(p4).not.toHaveBeenCalled();
  });

  it('restores and focuses hidden or minimized window on tray click and double-click', () => {
    const h = createHarness();
    h.controller.initTray();
    const tray = h.getTray()!;

    h.controller.handleWindowClose({ preventDefault: vi.fn() });
    expect(h.win?.visible).toBe(false);

    tray.emit('click');
    expect(h.win?.visible).toBe(true);
    expect(h.win?.showCount).toBe(1);
    expect(h.win?.focusCount).toBe(1);

    h.win!.minimized = true;
    h.win!.visible = false;
    tray.emit('double-click');
    expect(h.win?.minimized).toBe(false);
    expect(h.win?.visible).toBe(true);
    expect(h.win?.restoreCount).toBe(1);
    expect(h.win?.showCount).toBe(2);
    expect(h.win?.focusCount).toBe(2);
  });

  it('builds localized EN/RU tray menu and dynamically updates playback state and tooltip', () => {
    const h = createHarness({ defaultLocale: 'ru' });
    expect(h.controller.getLocale()).toBe('ru');

    h.controller.initTray();
    const tray = h.getTray()!;
    expect(tray.tooltips.at(-1)).toBe('GoyMusic');

    const initialRuMenu = tray.menus.at(-1)!;
    expect(initialRuMenu.map((item) => item.label ?? item.type)).toEqual([
      'Открыть GoyMusic',
      'Воспроизвести',
      'Предыдущий трек',
      'Следующий трек',
      'separator',
      'Выйти',
    ]);
    expect(initialRuMenu[1].enabled).toBe(false);
    expect(initialRuMenu[2].enabled).toBe(false);
    expect(initialRuMenu[3].enabled).toBe(false);

    // Switching to playing track enables playback items and updates tooltip + Pause label
    h.controller.setPlaybackState({ isPlaying: true, hasTrack: true, title: 'Midnight City', artist: 'M83' });
    expect(tray.tooltips.at(-1)).toBe('GoyMusic - Midnight City');
    const playingRuMenu = tray.menus.at(-1)!;
    expect(playingRuMenu[1].label).toBe('Пауза');
    expect(playingRuMenu[1].enabled).toBe(true);
    expect(playingRuMenu[2].enabled).toBe(true);
    expect(playingRuMenu[3].enabled).toBe(true);

    // Invoking menu actions sends tray actions, opens window, or requests quit
    playingRuMenu[1].click?.();
    playingRuMenu[2].click?.();
    playingRuMenu[3].click?.();
    expect(h.actions).toEqual(['toggle-play', 'prev', 'next']);

    // Switching locale to EN persists trayLocale and rebuilds menu immediately
    h.controller.setLocale('en');
    expect(h.getConfig().trayLocale).toBe('en');
    const writesAfterEn = h.getWriteCount();
    // Calling setLocale with the same locale does not rewrite config needlessly
    h.controller.setLocale('en');
    expect(h.getWriteCount()).toBe(writesAfterEn);

    const enMenu = tray.menus.at(-1)!;
    expect(enMenu.map((item) => item.label ?? item.type)).toEqual([
      'Open GoyMusic',
      'Pause',
      'Previous',
      'Next',
      'separator',
      'Quit',
    ]);

    h.win!.visible = false;
    enMenu[0].click?.();
    expect(h.win?.visible).toBe(true);

    enMenu[5].click?.();
    expect(h.getQuitRequestedCount()).toBe(1);
  });

  it('destroys tray cleanly and is idempotent', () => {
    const h = createHarness();
    h.controller.initTray();
    const tray = h.getTray()!;
    expect(h.controller.getState().hasTray).toBe(true);

    h.controller.destroyTray();
    h.controller.destroyTray();
    expect(tray.destroyedCount).toBe(1);
    expect(h.controller.getState().hasTray).toBe(false);
  });

  it('builds expected menu template order via buildTrayMenuTemplate', () => {
    const template = buildTrayMenuTemplate(
      'en',
      { isPlaying: false, hasTrack: true, title: 'Song' },
      {
        onOpen: () => {},
        onAction: () => {},
        onQuit: () => {},
      }
    );
    expect(template).toHaveLength(6);
    expect(template[4]).toEqual({ type: 'separator' });
    expect(template[1].label).toBe('Play');
    expect(template[1].enabled).toBe(true);
  });
});
