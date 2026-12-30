import React, { useState, useEffect, useRef, useSyncExternalStore } from 'react';
import { clearTokens } from '../../api/yt';
import { player } from '../../api/player';
import { historyStore } from '../../api/history';
import { historyManager } from '../../api/historyManager';
import { likedStore } from '../../api/likedStore';
import { likedManager } from '../../api/likedManager';
import { scLikedManager } from '../../api/scLikedManager';
import { clearAllOverrides, restoreOverridesFromFolder } from '../../api/localOverrides';
import { tracksStore } from '../../api/tracks';
import { streamCache } from '../../api/cache';
import { updateStore, useUpdateState } from '../../api/updateStore';
import { isSoundCloudEnabled, setSoundCloudEnabled, scConnect, scDisconnect, getScAccount, getScUid, getScToken, scEnsureProfile, scLoginViaWebviewDetailed, ScAccount, getScLocalOnlyCount, loadScLikedIds, loadScLocalOnlyIds, scSetLiked, getScBrowserPath, setScBrowserPath, getScLikeMode, setScLikeMode, ScLikeMode } from '../../api/soundcloud';
import { isYandexEnabled, setYandexEnabled, yandexAuthStart, yandexAuthPoll, yandexAuthStatus, yandexLogout, YandexDeviceCode } from '../../api/yandex';
import { YandexMusicIcon } from '../atoms/YandexMusicIcon';
import { YandexImportModal } from './YandexImportModal';
import { SpotifyImportModal } from './SpotifyImportModal';
import { ScEnableModal } from './ScEnableModal';
import styles from './SettingsView.module.css';
import { deckDim, deckDimming, deckSpeed, deckSpeeds, deckTime, deckTimes, isDeckLayout, isDeckNyanEnabled, setDeckLayout, setDeckNyanEnabled, sidebarButtons, sidebarStyles, sidebarWidth, subscribeDesktopLayout } from '../../utils/desktopLayout';
import { interfaceScales, isInterfaceScale, readInterfaceScale, setInterfaceScale } from '../../utils/interfaceScale';
import { Lang, useI18n } from '../../i18n';
import { Trash2, ShieldCheck, FolderOpen } from 'lucide-react';
import type { NativeHandoffResult } from '../../../electron/nativeHandoff';

interface SettingsViewProps {
    onLogout: () => void;
}

const nativeLaunchErrors: Record<Exclude<NativeHandoffResult, 'ready'>, string> = {
    unavailable: 'The Rust player is unavailable in this build.',
    busy: 'A launch or update is already in progress.',
    failed: 'The Rust player could not start. Electron is still open.',
    timeout: 'The Rust player took too long to open. Electron is still open.',
    'queue-too-large': 'The queue is too large to transfer. Electron is still open.',
};

export const SettingsView: React.FC<SettingsViewProps> = ({ onLogout }) => {
    const { lang, setLang, t } = useI18n();
    const [closeImmediately, setCloseImmediately] = useState(false);
    const [nativeAvailable, setNativeAvailable] = useState(false);
    const [nativeLaunch, setNativeLaunch] = useState<NativeHandoffResult | 'starting' | null>(null);
    const deckEnabled = useSyncExternalStore(subscribeDesktopLayout, isDeckLayout);
    const nyanEnabled = useSyncExternalStore(subscribeDesktopLayout, isDeckNyanEnabled);
    const speed = useSyncExternalStore(subscribeDesktopLayout, deckSpeed.read);
    const dim = useSyncExternalStore(subscribeDesktopLayout, deckDim.read);
    const time = useSyncExternalStore(subscribeDesktopLayout, deckTime.read);
    const buttons = useSyncExternalStore(subscribeDesktopLayout, sidebarButtons.read);
    const width = useSyncExternalStore(subscribeDesktopLayout, sidebarWidth.read);
    const [scale, setScale] = useState(readInterfaceScale);
    const [yandexModalOpen, setYandexModalOpen] = useState(false);
    const [spotifyModalOpen, setSpotifyModalOpen] = useState(false);
    const [rpcEnabled, setRpcEnabled] = useState(player.rpcEnabled);
    const [scEnabled, setScEnabled] = useState(isSoundCloudEnabled());
    const [scAccount, setScAccount] = useState<ScAccount | null>(null);
    const [scTokenInput, setScTokenInput] = useState('');
    const [scRefreshTokenInput, setScRefreshTokenInput] = useState('');
    const [scConnecting, setScConnecting] = useState(false);
    const [scError, setScError] = useState(false);
    const [scLocalCount, setScLocalCount] = useState(0);
    const [scUploading, setScUploading] = useState(false);
    const [scEnableModalOpen, setScEnableModalOpen] = useState(false);
    const [scBrowserPath, setScBrowserPathState] = useState<string>(getScBrowserPath());
    const [scLikeMode, setScLikeModeState] = useState<ScLikeMode>(() => getScLikeMode());
    const [yandexEnabled, setYandexEnabledState] = useState(isYandexEnabled());
    const [yandexConnected, setYandexConnected] = useState(false);
    const [yandexLogin, setYandexLogin] = useState('');
    const [yandexDeviceCode, setYandexDeviceCode] = useState<YandexDeviceCode | null>(null);
    const [yandexConnecting, setYandexConnecting] = useState(false);
    const [yandexError, setYandexError] = useState('');
    const [yandexCodeCopied, setYandexCodeCopied] = useState(false);
    const [normalizationEnabled, setNormalizationEnabled] = useState(player.normalizationEnabled);
    const [historyEnabled, setHistoryEnabled] = useState(historyManager.isEnabled);
    const [historyCleanup, setHistoryCleanup] = useState(historyManager.cleanupInterval);
    const [likedEnabled, setLikedEnabled] = useState(likedManager.isEnabled);
    const [songsPath, setSongsPath] = useState<string>('');
    const [pathWarning, setPathWarning] = useState(false);
    const [restoreProgress, setRestoreProgress] = useState<string | null>(null);
    const updateState = useUpdateState();

    useEffect(() => {
        const unsubscribe = player.subscribe((event) => {
            if (event === 'state') {
                setRpcEnabled(player.rpcEnabled);
                setNormalizationEnabled(player.normalizationEnabled);
            }
        });
        return unsubscribe;
    }, []);

    useEffect(() => {
        (window as any).bridge.getSongsPath().then(setSongsPath);
    }, []);

    useEffect(() => {
        let alive = true;
        (window as any).bridge?.getCloseBehavior?.()?.then((res: any) => {
            if (!alive) return;
            setCloseImmediately(typeof res === 'boolean' ? res : Boolean(res?.closeImmediately));
        })?.catch(() => { /* ignore */ });
        return () => { alive = false; };
    }, []);

    useEffect(() => {
        let alive = true;
        void window.bridge?.hasNativePreview?.().then(available => {
            if (alive) setNativeAvailable(available);
        }).catch(() => {});
        return () => { alive = false; };
    }, []);

    const nativeStarting = nativeLaunch === 'starting' || nativeLaunch === 'ready';
    const launchNative = async () => {
        if (nativeStarting) return;
        setNativeLaunch('starting');
        try {
            setNativeLaunch(await window.bridge.launchNativePreview(player.snapshotForNativeHandoff(), {
                soundcloud: isSoundCloudEnabled(),
                scAccount: getScToken() ? getScUid() : undefined,
                yandex: isYandexEnabled(),
                volume: Math.max(0, Math.min(1, player.volume / 100)),
            }));
        } catch {
            setNativeLaunch('failed');
        }
    };

    const handleToggleCloseBehavior = (checked: boolean) => {
        setCloseImmediately(checked);
        (window as any).bridge?.setCloseBehavior?.(checked)?.then((res: any) => {
            if (res && typeof res.closeImmediately === 'boolean') {
                setCloseImmediately(res.closeImmediately);
            }
        })?.catch(() => { /* ignore */ });
    };

    const handleChangeSongsFolder = async () => {
        const picked = await (window as any).bridge.pickSongsFolder();
        if (!picked) return;
        await (window as any).bridge.setSongsPath(picked);
        setSongsPath(picked);
        setPathWarning(true);
    };

    const handleResetSongsFolder = async () => {
        await (window as any).bridge.setSongsPath('');
        const newPath = await (window as any).bridge.getSongsPath();
        setSongsPath(newPath);
        setPathWarning(false);
    };

    const clearCache = async () => {
        player.reset();
        // Ссылки на стримы лежат в IndexedDB и живут часами -- сессионный кэш Electron
        // их не задевает. Без этого закэшированная ссылка не на ту запись переживает
        // и сброс, и обновление приложения.
        await streamCache.clearStreams();
        await (window as any).bridge.clearCache();
        alert(t('Local player cache, stream links and logs cleared.'));
    };

    const handleToggleRPC = () => {
        player.toggleRPC();
    };

    const handleToggleSc = () => {
        const next = !scEnabled;
        if (next && !likedEnabled) {
            setScEnableModalOpen(true);
        } else {
            setScEnabled(next);
            setSoundCloudEnabled(next);
        }
    };

    const handleScEnableModal = (enable: boolean) => {
        setScEnableModalOpen(false);
        if (enable) {
            setScEnabled(true);
            setSoundCloudEnabled(true);
            if (!likedEnabled) {
                likedManager.toggleEnabled(true);
                setLikedEnabled(true);
            }
            loadScLikedIds();
            loadScLocalOnlyIds();
        }
    };

    // При открытии настроек перепроверяем сохранённый SC-токен.
    useEffect(() => {
        if (!scEnabled || !getScToken()) { setScAccount(null); return; }
        let alive = true;
        getScAccount().then(acc => { if (alive) setScAccount(acc); });
        return () => { alive = false; };
    }, [scEnabled]);

    useEffect(() => {
        setScLocalCount(getScLocalOnlyCount());
    }, [scAccount]);

    const handleScConnect = async () => {
        if (scConnecting || !scTokenInput.trim()) return;
        setScConnecting(true);
        setScError(false);
        const acc = await scConnect(scTokenInput, scRefreshTokenInput);
        if (acc) {
            setScAccount(acc);
            setScTokenInput('');
            setScRefreshTokenInput('');
        } else {
            setScError(true);
        }
        setScConnecting(false);
    };

    const handleScLogin = async () => {
        if (scConnecting) return;
        setScConnecting(true);
        setScError(false);
        if (scLikeMode === 'electron') {
            const res = await scLoginViaWebviewDetailed();
            if (res.status === 'ok') {
                setScAccount(res.account);
                setScError(false);
                void scLikedManager.sync();
                setScLocalCount(getScLocalOnlyCount());
            } else if (res.status === 'error') {
                setScError(true);
            }
        } else {
            const ok = await scEnsureProfile();
            if (ok) {
                const acc = await getScAccount();
                setScAccount(acc);
            } else {
                setScError(true);
            }
        }
        setScConnecting(false);
    };

    const handleToggleScLikeMode = (checked: boolean) => {
        const next: ScLikeMode = checked ? 'electron' : 'legacy';
        setScLikeMode(next);
        setScLikeModeState(next);
    };

    const handlePickScBrowser = async () => {
        const picked = await (window as any).bridge.pickScBrowser();
        if (picked) {
            setScBrowserPath(picked);
            setScBrowserPathState(picked);
        }
    };

    const handleResetScBrowser = () => {
        setScBrowserPath('');
        setScBrowserPathState('');
    };

    const handleScDisconnect = async () => {
        await scDisconnect();
        setScAccount(null);
        setScError(false);
        const count = getScLocalOnlyCount();
        setScLocalCount(count);
    };

    const handleScUploadLikes = async () => {
        if (scUploading || !scAccount) return;
        setScUploading(true);
        try {
            const all = await likedStore.getAllScTracks();
            const localOnly = all.filter(e => e.localOnly);
            const hydrated = await likedStore.hydrateScTracks(localOnly);
            let done = 0;
            for (const entry of hydrated) {
                const ok = await scSetLiked(entry.scId, entry.track.scUrl || entry.track.id, true);
                if (ok) {
                    await likedStore.putScTrack({ ...entry, localOnly: false });
                    done++;
                }
            }
            window.dispatchEvent(new CustomEvent('app-toast', {
                detail: { message: t('Synced {done}/{total} local likes to SoundCloud', { done, total: localOnly.length }), type: done === localOnly.length ? 'success' : 'info' },
            }));
            await loadScLocalOnlyIds();
            setScLocalCount(getScLocalOnlyCount());
        } catch (e) {
            console.error('[sc-likes] upload failed', e);
        }
        setScUploading(false);
    };

    // При открытии настроек / включении интеграции перепроверяем статус авторизации в Yandex.
    useEffect(() => {
        if (!yandexEnabled) { setYandexConnected(false); setYandexLogin(''); return; }
        let alive = true;
        yandexAuthStatus().then(res => {
            if (!alive) return;
            setYandexConnected(res.connected);
            setYandexLogin(res.login || '');
        });
        return () => { alive = false; };
    }, [yandexEnabled]);

    const handleToggleYandex = () => {
        const next = !yandexEnabled;
        setYandexEnabledState(next);
        setYandexEnabled(next);
    };

    const yandexPollCancelled = useRef(false);

    const handleYandexLogin = async () => {
        if (yandexConnecting) return;
        yandexPollCancelled.current = false;
        setYandexConnecting(true);
        setYandexError('');
        const code = await yandexAuthStart();
        if (!code) {
            setYandexError(t('Failed to start device login.'));
            setYandexConnecting(false);
            return;
        }
        setYandexDeviceCode(code);
        try { (window as any).bridge.openExternal(code.verificationUrl); } catch { /* ignore */ }

        const deadline = Date.now() + code.expiresIn * 1000;
        const poll = async () => {
            if (yandexPollCancelled.current) return;
            if (Date.now() > deadline) {
                setYandexError(t('Code expired - try again.'));
                setYandexDeviceCode(null);
                setYandexConnecting(false);
                return;
            }
            const res = await yandexAuthPoll(code.deviceCode);
            if (yandexPollCancelled.current) return;
            if (res.status === 'ok') {
                setYandexConnected(true);
                setYandexLogin(res.login);
                setYandexDeviceCode(null);
                setYandexConnecting(false);
            } else if (res.status === 'error') {
                setYandexError(res.message);
                setYandexDeviceCode(null);
                setYandexConnecting(false);
            } else {
                setTimeout(poll, code.interval * 1000);
            }
        };
        setTimeout(poll, code.interval * 1000);
    };

    const handleYandexCancelLogin = () => {
        yandexPollCancelled.current = true;
        setYandexDeviceCode(null);
        setYandexConnecting(false);
    };

    const handleCopyYandexCode = () => {
        if (!yandexDeviceCode) return;
        navigator.clipboard.writeText(yandexDeviceCode.userCode).then(() => {
            setYandexCodeCopied(true);
            setTimeout(() => setYandexCodeCopied(false), 2000);
        }).catch(() => { /* ignore */ });
    };

    const handleYandexDisconnect = async () => {
        await yandexLogout();
        setYandexConnected(false);
        setYandexLogin('');
    };

    const handleToggleNormalization = () => {
        player.toggleNormalization();
    };

    const handleToggleHistory = () => {
        historyManager.toggleHistory();
        setHistoryEnabled(historyManager.isEnabled);
    };

    const handleCleanupChange = (interval: any) => {
        historyManager.setCleanupInterval(interval);
        setHistoryCleanup(interval);
    };

    const handleToggleLiked = () => {
        const newVal = !likedEnabled;
        likedManager.toggleEnabled(newVal);
        setLikedEnabled(newVal);
    };

    const clearLikedData = async () => {
        if (confirm(t('This will delete all locally mirrored liked tracks. Metadata and sorting by album for Liked Songs will be unavailable until next sync. Continue?'))) {
            await likedStore.clearAllTracks();
            await likedStore.clearYtImport();
            await likedStore.setVirtualCount(0);
            alert(t('Liked songs cache cleared.'));
        }
    };

    const handleRestoreOverrides = async () => {
        setRestoreProgress(t('Scanning...'));
        try {
            const count = await restoreOverridesFromFolder(
                await tracksStore.getAllIds(),
                (done, total) => setRestoreProgress(`${done}/${total}`),
            );
            alert(count > 0 ? t('Restored {count} overrides.', { count }) : t('Nothing to restore: all files in the folder are already bound.'));
        } catch (e: any) {
            alert(t('Restore failed: {error}', { error: String(e?.message || e) }));
        } finally {
            setRestoreProgress(null);
        }
    };

    const handleResetOverrides = async () => {
        const ok = confirm(
            t('This will RESET all local track overrides (bindings).\n\nOnly the links will be removed (files in Songs folder are NOT deleted).\n\nPress OK only if you understand why you need this.')
        );
        if (!ok) return;
        await clearAllOverrides();
        alert(t('Local overrides reset.'));
    };

    return (
        <>
        <div className={styles.container}>
            <h2 className={styles.title}>{t('Settings')}</h2>

            <section className={styles.section} aria-labelledby="general-title">
                <h3 id="general-title" className={styles.sectionTitle}>{t('General')}</h3>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <label htmlFor="app-language">{t('Language')}</label>
                        <span id="language-description" className={styles.subtitle}>{t('Choose the application display language.')}</span>
                    </div>
                    <select
                        id="app-language"
                        aria-describedby="language-description"
                        className={styles.select}
                        value={lang}
                        onChange={(e) => setLang(e.target.value as Lang)}
                    >
                        <option value="en">English</option>
                        <option value="ru">Русский</option>
                    </select>
                </div>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Close app immediately on window close')}</span>
                        <span className={styles.subtitle}>{t('When off, closing the window hides GoyMusic to the system tray and keeps music playing.')}</span>
                    </div>
                    <label className={styles.switch}>
                        <input
                            type="checkbox"
                            checked={closeImmediately}
                            onChange={(e) => handleToggleCloseBehavior(e.target.checked)}
                        />
                        <span className={styles.slider}></span>
                    </label>
                </div>
            </section>

            <section className={styles.section} aria-labelledby="appearance-title">
                <h3 id="appearance-title" className={styles.sectionTitle}>{t('Appearance')}</h3>
                <button type="button" className={styles.layoutButton} aria-pressed={deckEnabled}
                    aria-describedby="layout-description" onClick={() => setDeckLayout(!deckEnabled)}>
                    {t('Experimental Deck Layout')}
                    <span aria-hidden="true">{deckEnabled ? t('On') : t('Off')}</span>
                </button>
                <p id="layout-description" className={styles.subtitle}>
                    {t('Use the Deck player layout. Switch off to return to the classic player.')}
                </p>
                {nativeAvailable && (
                    <div className={styles.row}>
                        <div className={styles.col}>
                            <span>{t('Experimental Rust player')}</span>
                            <span id="native-preview-description" className={styles.subtitle}>
                                {t('Rust uses your connected accounts and imports your library. Your queue is copied on first launch. You can return to Electron in Settings.')}
                            </span>
                            {nativeLaunch && nativeLaunch !== 'starting' && nativeLaunch !== 'ready' && (
                                <span role="alert" className={`${styles.subtitle} ${styles.updateStatusError}`}>
                                    {t(nativeLaunchErrors[nativeLaunch])}
                                </span>
                            )}
                        </div>
                        <button type="button" className={styles.btnSecondary} disabled={nativeStarting}
                            aria-describedby="native-preview-description" onClick={() => { void launchNative(); }}>
                            {nativeStarting ? t('Opening Rust player...') : t('Try Rust player')}
                        </button>
                    </div>
                )}
                <div className={styles.row}>
                    <label htmlFor="sidebar-buttons">{t('Sidebar buttons')}</label>
                    <select className={styles.select} id="sidebar-buttons" value={buttons} onChange={e => sidebarButtons.set(e.target.value)}>
                        {Object.entries(sidebarStyles).map(([value, label]) => <option key={value} value={value}>{t(label)}</option>)}
                    </select>
                </div>
                <div className={styles.row}>
                    <label htmlFor="sidebar-width">{t('Sidebar width')}</label>
                    <select className={styles.select} id="sidebar-width" value={width} onChange={e => sidebarWidth.set(e.target.value)}>
                        {Object.entries(sidebarStyles).map(([value, label]) => <option key={value} value={value}>{t(label)}</option>)}
                    </select>
                </div>
                {deckEnabled && (
                    <>
                        <div className={styles.row}>
                            <label htmlFor="deck-dimming">{t('Dimming')}</label>
                            <select className={styles.select} id="deck-dimming" value={dim} onChange={e => deckDim.set(e.target.value)}>
                                {Object.entries(deckDimming).map(([value, label]) => <option key={value} value={value}>{t(label)}</option>)}
                            </select>
                        </div>
                        <div className={styles.row}>
                            <label htmlFor="deck-speed">{t('Transition speed')}</label>
                            <select className={styles.select} id="deck-speed" value={speed} onChange={e => deckSpeed.set(e.target.value)}>
                                {Object.entries(deckSpeeds).map(([value, label]) => <option key={value} value={value}>{t(label)}</option>)}
                            </select>
                        </div>
                        <div className={styles.row}>
                            <label htmlFor="deck-time">{t('Playback time')}</label>
                            <select className={styles.select} id="deck-time" value={time} onChange={e => deckTime.set(e.target.value)}>
                                {Object.entries(deckTimes).map(([value, label]) => <option key={value} value={value}>{t(label)}</option>)}
                            </select>
                        </div>
                        <button type="button" className={styles.nyanToggle} aria-pressed={nyanEnabled}
                            onClick={() => setDeckNyanEnabled(!nyanEnabled)}>
                            {t('Nyan Cat on the progress bar')}
                            <span aria-hidden="true">{nyanEnabled ? t('On') : t('Off')}</span>
                        </button>
                    </>
                )}
            </section>

            <section className={styles.section} aria-labelledby="accessibility-title">
                <h3 id="accessibility-title" className={styles.sectionTitle}>{t('Accessibility')}</h3>
                <div className={`${styles.row} ${styles.scaleRow}`}>
                    <div className={styles.col}>
                        <label htmlFor="interface-scale">{t('Interface scale')}</label>
                        <span id="scale-description" className={styles.subtitle}>{t('Text, artwork and controls in windowed and full-screen mode.')}</span>
                    </div>
                    <select id="interface-scale" aria-describedby="scale-description" className={styles.select} value={scale} onChange={event => {
                        const next = Number(event.target.value);
                        if (isInterfaceScale(next)) {
                            setInterfaceScale(next);
                            setScale(next);
                        }
                    }}>
                        {interfaceScales.map(percent => <option key={percent} value={percent}>{percent}%</option>)}
                    </select>
                </div>
            </section>

            <div className={styles.section}>
                <h3 className={styles.sectionTitle}>{t('Imports')}</h3>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Import from Yandex Music')}</span>
                        <span className={styles.subtitle}>{t('Like tracks on YouTube Music that match your Yandex Music likes.')}</span>
                    </div>
                    <button className={styles.btnSecondary} onClick={() => setYandexModalOpen(true)}>
                        {t('Import')}
                    </button>
                </div>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Import from Spotify')}</span>
                        <span className={styles.subtitle}>{t('Like tracks on YouTube Music that match your Spotify liked songs.')}</span>
                    </div>
                    <button className={styles.btnSecondary} onClick={() => setSpotifyModalOpen(true)}>
                        {t('Import')}
                    </button>
                </div>
            </div>

            <div className={styles.section}>
                <h3 className={styles.sectionTitle}>{t('Integrations')}</h3>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Discord Rich Presence')}</span>
                        <span className={styles.subtitle}>{t("Show what you're listening to in Discord.")}</span>
                    </div>
                    <label className={styles.switch}>
                        <input
                            type="checkbox"
                            checked={rpcEnabled}
                            onChange={handleToggleRPC}
                        />
                        <span className={styles.slider}></span>
                    </label>
                </div>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>SoundCloud</span>
                        <span className={styles.subtitle}>{t('Mix SoundCloud tracks into search & radio - no account or token required.')}</span>
                    </div>
                    <label className={styles.switch}>
                        <input
                            type="checkbox"
                            checked={scEnabled}
                            onChange={handleToggleSc}
                        />
                        <span className={styles.slider}></span>
                    </label>
                </div>
                {scEnabled && (
                    <div className={styles.row}>
                        <div className={styles.col}>
                            <span>{scAccount ? t('SoundCloud account - {username}', { username: scAccount.username }) : t('SoundCloud account (optional)')}</span>
                            <span className={styles.subtitle}>
                                {scAccount
                                    ? t('Connected - likes & personal recommendations enabled.')
                                    : t('Log in to like tracks on SoundCloud (recommended). Pasting a token only enables reading, not liking (blocked by SoundCloud bot-protection).')}
                            </span>
                            {scError && (
                                <span className={styles.subtitle} style={{ color: 'var(--danger)' }}>
                                    {t('Invalid token - check it and try again.')}
                                </span>
                            )}
                        </div>
                        {scAccount ? (
                            <div style={{ display: 'flex', flexDirection: 'column', gap: '0.5rem', alignItems: 'flex-end' }}>
                                <button
                                    onClick={handleScDisconnect}
                                    style={{ padding: '6px 14px', borderRadius: 6, border: '1px solid var(--border-color)', background: 'rgba(255,255,255,0.06)', color: 'var(--text-main)', cursor: 'pointer', fontSize: 13 }}
                                >{t('Disconnect')}</button>
                                {scLocalCount > 0 && (
                                    <button
                                        onClick={handleScUploadLikes}
                                        disabled={scUploading}
                                        style={{
                                            padding: '6px 14px', borderRadius: 6, border: 'none',
                                            background: scUploading ? '#888' : 'var(--brand-soundcloud)',
                                            color: '#fff', cursor: scUploading ? 'default' : 'pointer',
                                            fontSize: 13, opacity: scUploading ? 0.6 : 1, whiteSpace: 'nowrap'
                                        }}
                                    >{scUploading ? t('Syncing...') : t('Sync {count} local likes -> SC', { count: scLocalCount })}</button>
                                )}
                            </div>
                        ) : (
                            <div style={{ display: 'flex', flexDirection: 'column', gap: '0.5rem', alignItems: 'flex-end' }}>
                                <button
                                    onClick={handleScLogin}
                                    disabled={scConnecting}
                                    style={{ padding: '6px 14px', borderRadius: 6, border: 'none', background: 'var(--brand-soundcloud)', color: '#fff', cursor: scConnecting ? 'default' : 'pointer', fontSize: 13, opacity: scConnecting ? 0.6 : 1, whiteSpace: 'nowrap' }}
                                >{scConnecting ? '...' : t('Log in to SoundCloud')}</button>
                                <div style={{ display: 'flex', flexDirection: 'column', gap: '0.4rem', alignItems: 'flex-end' }}>
                                    <div style={{ display: 'flex', gap: '0.5rem', alignItems: 'center' }}>
                                        <input
                                            type="password"
                                            placeholder={t('or paste oauth_token')}
                                            value={scTokenInput}
                                            onChange={(e) => setScTokenInput(e.target.value)}
                                            onKeyDown={(e) => { if (e.key === 'Enter') handleScConnect(); }}
                                            style={{ padding: '6px 10px', borderRadius: 6, border: '1px solid var(--border-color)', background: 'rgba(0,0,0,0.25)', color: 'var(--text-main)', fontSize: 13, width: 180 }}
                                        />
                                        <button
                                            onClick={handleScConnect}
                                            disabled={scConnecting || !scTokenInput.trim()}
                                            style={{ padding: '6px 14px', borderRadius: 6, border: '1px solid var(--border-color)', background: 'rgba(255,255,255,0.06)', color: 'var(--text-main)', cursor: scConnecting ? 'default' : 'pointer', fontSize: 13, opacity: (scConnecting || !scTokenInput.trim()) ? 0.6 : 1 }}
                                        >{t('Use token')}</button>
                                    </div>
                                    <input
                                        type="password"
                                        placeholder={t('oauth_refresh_token (optional)')}
                                        value={scRefreshTokenInput}
                                        onChange={(e) => setScRefreshTokenInput(e.target.value)}
                                        onKeyDown={(e) => { if (e.key === 'Enter') handleScConnect(); }}
                                        style={{ padding: '6px 10px', borderRadius: 6, border: '1px solid var(--border-color)', background: 'rgba(0,0,0,0.25)', color: 'var(--text-main)', fontSize: 13, width: 268 }}
                                    />
                                </div>
                            </div>
                        )}
                    </div>
                )}
                {scEnabled && (
                    <div className={styles.row}>
                        <div className={styles.col}>
                            <span>{t('Fast SoundCloud likes')}</span>
                            <span className={styles.subtitle}>{t('Use built-in Electron session without opening an external browser')}</span>
                        </div>
                        <label className={styles.switch}>
                            <input
                                type="checkbox"
                                checked={scLikeMode === 'electron'}
                                onChange={(e) => handleToggleScLikeMode(e.target.checked)}
                            />
                            <span className={styles.slider}></span>
                        </label>
                    </div>
                )}
                {scEnabled && scLikeMode === 'legacy' && (
                    <div className={styles.row}>
                        <div className={styles.col}>
                            <span>{t('Browser for SC likes')}</span>
                            <span className={styles.subtitle} style={{ wordBreak: 'break-all' }}>
                                {scBrowserPath || t('Auto (system default browser, or Chrome)')}
                            </span>
                        </div>
                        <div style={{ display: 'flex', gap: '8px', flexShrink: 0 }}>
                            <button className={styles.btnSecondary} onClick={handlePickScBrowser}>
                                {t('Browse...')}
                            </button>
                            {scBrowserPath && (
                                <button className={styles.btnSecondary} onClick={handleResetScBrowser}>
                                    {t('Reset')}
                                </button>
                            )}
                        </div>
                    </div>
                )}
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span style={{ display: 'flex', alignItems: 'center', gap: 6 }}><YandexMusicIcon size={16} />Yandex Music</span>
                        <span className={styles.subtitle}>{t('Mix Yandex Music into search, radio & My Wave - sign in via device code.')}</span>
                    </div>
                    <label className={styles.switch}>
                        <input
                            type="checkbox"
                            checked={yandexEnabled}
                            onChange={handleToggleYandex}
                        />
                        <span className={styles.slider}></span>
                    </label>
                </div>
                {yandexEnabled && (
                    <div className={styles.row}>
                        <div className={styles.col}>
                            <span>{yandexConnected ? t('Yandex account - {login}', { login: yandexLogin }) : t('Yandex account')}</span>
                            <span className={styles.subtitle}>
                                {yandexConnected
                                    ? t('Connected - likes, My Wave & streaming enabled.')
                                    : t('Sign in required: Yandex Music has no anonymous API access, unlike SoundCloud.')}
                            </span>
                            {yandexError && (
                                <span className={styles.subtitle} style={{ color: 'var(--danger)' }}>
                                    {yandexError}
                                </span>
                            )}
                            {yandexDeviceCode && (
                                <span className={styles.subtitle} style={{ color: 'var(--warning)' }}>
                                    {t('Enter code')}{' '}
                                    <strong
                                        onClick={handleCopyYandexCode}
                                        title={t('Click to copy')}
                                        style={{ cursor: 'pointer', textDecoration: 'underline dotted', userSelect: 'all' }}
                                    >{yandexDeviceCode.userCode}</strong>
                                    {yandexCodeCopied && <span style={{ color: 'var(--success)' }}> ({t('copied!')})</span>}
                                    {' '}{t('at {url} (opened in browser)', { url: yandexDeviceCode.verificationUrl })}
                                </span>
                            )}
                        </div>
                        {yandexConnected ? (
                            <button
                                onClick={handleYandexDisconnect}
                                style={{ padding: '6px 14px', borderRadius: 6, border: '1px solid var(--border-color)', background: 'rgba(255,255,255,0.06)', color: 'var(--text-main)', cursor: 'pointer', fontSize: 13 }}
                            >{t('Disconnect')}</button>
                        ) : yandexDeviceCode ? (
                            <button
                                onClick={handleYandexCancelLogin}
                                style={{ padding: '6px 14px', borderRadius: 6, border: '1px solid var(--border-color)', background: 'rgba(255,255,255,0.06)', color: 'var(--text-main)', cursor: 'pointer', fontSize: 13 }}
                            >{t('Cancel')}</button>
                        ) : (
                            <button
                                onClick={handleYandexLogin}
                                disabled={yandexConnecting}
                                style={{ display: 'flex', alignItems: 'center', gap: 6, padding: '6px 14px', borderRadius: 6, border: 'none', background: '#ffee00', color: '#110503', fontWeight: 600, cursor: yandexConnecting ? 'default' : 'pointer', fontSize: 13, opacity: yandexConnecting ? 0.6 : 1, whiteSpace: 'nowrap' }}
                            ><YandexMusicIcon size={14} />{yandexConnecting ? '...' : t('Log in to Yandex Music')}</button>
                        )}
                    </div>
                )}
            </div>

            <div className={styles.section}>
                <h3 className={styles.sectionTitle}>{t('Audio')}</h3>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Loudness Normalization')}</span>
                        <span className={styles.subtitle}>{t("Automatically adjust volume to YouTube's target level (-14 LUFS).")}</span>
                    </div>
                    <label className={styles.switch}>
                        <input 
                            type="checkbox" 
                            checked={normalizationEnabled} 
                            onChange={handleToggleNormalization} 
                        />
                        <span className={styles.slider}></span>
                    </label>
                </div>
            </div>

            <div className={styles.section}>
                <h3 className={styles.sectionTitle}>{t('Data & Privacy')}</h3>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Mirror Liked Songs')}</span>
                        <span className={styles.subtitle}>
                            {t('Store a local copy of your liked tracks.')} <br/>
                            <strong style={{ color: 'var(--accent)' }}>{t('Required for "By Album" sorting and proper History tracking.')}</strong>
                        </span>
                    </div>
                    <label className={styles.switch}>
                        <input 
                            type="checkbox" 
                            checked={likedEnabled} 
                            disabled={scEnabled}
                            onChange={handleToggleLiked} 
                        />
                        <span className={styles.slider}></span>
                    </label>
                </div>

                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Clear Liked Cache')}</span>
                        <span className={styles.subtitle}>{t('Delete local mirror of Liked Songs database.')}</span>
                    </div>
                    <button className={styles.btnDanger} onClick={clearLikedData}>
                        <Trash2 size={14} style={{ marginRight: '6px' }} />
                        {t('Clear')}
                    </button>
                </div>

                <div className={styles.divider} />

                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Enable Local History')}</span>
                        <span className={styles.subtitle}>{t('Save your listening history locally using IndexedDB.')}</span>
                    </div>
                    <label className={styles.switch}>
                        <input 
                            type="checkbox" 
                            checked={historyEnabled} 
                            onChange={handleToggleHistory} 
                        />
                        <span className={styles.slider}></span>
                    </label>
                </div>

                <div className={`${styles.row} ${!historyEnabled ? styles.disabled : ''}`}>
                    <div className={styles.col}>
                        <span>{t('Auto-Cleanup')}</span>
                        <span className={styles.subtitle}>{t('Automatically remove old history entries.')}</span>
                    </div>
                    <select 
                        className={styles.select}
                        value={historyCleanup}
                        onChange={(e) => handleCleanupChange(e.target.value as any)}
                        disabled={!historyEnabled}
                    >
                        <option value="none">{t('Keep Forever')}</option>
                        <option value="weekly">{t('Older than 1 week')}</option>
                        <option value="monthly">{t('Older than 1 month')}</option>
                        <option value="yearly">{t('Older than 1 year')}</option>
                    </select>
                </div>

                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Clear All History')}</span>
                        <span className={styles.subtitle}>{t('Permanently delete all tracks from local history.')}</span>
                    </div>
                    <button 
                        className={styles.btnDanger} 
                        onClick={async () => {
                            if (confirm(t('Are you sure you want to clear your local history?'))) {
                                await historyStore.clearAll();
                                alert(t('History cleared.'));
                            }
                        }}
                    >
                        <Trash2 size={16} style={{ marginRight: '8px' }} />
                        {t('Clear')}
                    </button>
                </div>
            </div>

            <div className={styles.section}>
                <h3 className={styles.sectionTitle}>{t('Local Storage')}</h3>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Songs Folder')}</span>
                        <span className={styles.subtitle} style={{ wordBreak: 'break-all' }}>{songsPath || '...'}</span>
                    </div>
                    <div style={{ display: 'flex', gap: '8px', flexShrink: 0 }}>
                        <button className={styles.btnSecondary} onClick={() => (window as any).bridge.openSongsFolder()}>
                            <FolderOpen size={14} style={{ marginRight: '6px' }} />
                            {t('Open')}
                        </button>
                        <button className={styles.btnSecondary} onClick={handleChangeSongsFolder}>
                            {t('Change')}
                        </button>
                        <button className={styles.btnSecondary} onClick={handleResetSongsFolder}>
                            {t('Reset')}
                        </button>
                    </div>
                </div>
                {pathWarning && (
                    <div className={styles.row} style={{ flexDirection: 'column', alignItems: 'flex-start', gap: '4px' }}>
                        <span className={styles.subtitle} style={{ color: 'var(--warning)' }}>
                            {t('Folder changed. Files from the old folder must be moved manually, otherwise overrides will stop working.')}
                        </span>
                    </div>
                )}
                <div className={styles.row}>
                    <span className={styles.subtitle}>
                        {t("If saving fails, run the app as administrator or choose a folder that doesn't require admin rights.")}
                    </span>
                </div>

                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Restore Local Overrides')}</span>
                        <span className={styles.subtitle}>
                            {t('Rebinds files from the Songs folder to their tracks, e.g. after reinstalling the app.')}
                        </span>
                    </div>
                    <button className={styles.btnSecondary} onClick={handleRestoreOverrides} disabled={restoreProgress !== null}>
                        {restoreProgress ?? t('Restore')}
                    </button>
                </div>

                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Reset Local Overrides')}</span>
                        <span className={styles.subtitle} style={{ color: 'var(--danger)' }}>
                            {t('Dangerous: clears all bindings. Click only if you know why you need this.')}
                        </span>
                    </div>
                    <button className={styles.btnDanger} onClick={handleResetOverrides}>
                        <Trash2 size={14} style={{ marginRight: '6px' }} />
                        {t('Reset')}
                    </button>
                </div>
            </div>

            <section className={styles.section} aria-labelledby="updates-title">
                <h3 id="updates-title" className={styles.sectionTitle}>{t('Updates')}</h3>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Current version')}</span>
                        <span className={styles.subtitle}>
                            {updateState.currentVersion ? t('Version {version}', { version: updateState.currentVersion }) : t('Version unknown')}
                        </span>
                        {updateState.status === 'checking' && (
                            <span className={styles.subtitle}>{t('Checking for updates...')}</span>
                        )}
                        {updateState.isDevBuild && updateState.status !== 'checking' && (
                            <span className={styles.subtitle}>{t('Update checks are available in installed builds.')}</span>
                        )}
                        {updateState.status === 'up-to-date' && !updateState.isDevBuild && (
                            <span className={`${styles.subtitle} ${styles.updateStatusSuccess}`}>{t('Up to date')}</span>
                        )}
                        {updateState.status === 'error' && (
                            <span className={`${styles.subtitle} ${styles.updateStatusError}`}>
                                {updateState.errorMessage || t('Failed to check for updates.')}
                            </span>
                        )}
                    </div>
                    <button
                        type="button"
                        className={styles.btnSecondary}
                        onClick={() => { void updateStore.checkForUpdates(); }}
                        disabled={
                            updateState.status === 'checking' ||
                            updateState.status === 'downloading' ||
                            updateState.status === 'downloaded'
                        }
                    >
                        {updateState.status === 'checking'
                            ? t('Checking...')
                            : updateState.status === 'error'
                                ? t('Retry')
                                : t('Check for updates')}
                    </button>
                </div>

                {updateState.status === 'available' && (
                    <div className={styles.row}>
                        <div className={styles.col}>
                            <span>{t('Update available')}</span>
                            <span className={styles.subtitle}>
                                {t('Version {version} is ready to download.', { version: updateState.availableVersion || '' })}
                            </span>
                        </div>
                        <button
                            type="button"
                            className={styles.btnPrimary}
                            onClick={() => { void updateStore.downloadUpdate(); }}
                        >
                            {t('Download update')}
                        </button>
                    </div>
                )}

                {updateState.status === 'downloading' && (
                    <div className={styles.row}>
                        <div className={`${styles.col} ${styles.updateProgressCol}`}>
                            <span>{t('Downloading update')}</span>
                            <span className={styles.subtitle}>{updateState.progress}%</span>
                            <div
                                className={styles.updateProgressBar}
                                role="progressbar"
                                aria-label={t('Downloading update')}
                                aria-valuemin={0}
                                aria-valuemax={100}
                                aria-valuenow={updateState.progress}
                            >
                                <div
                                    className={styles.updateProgressFill}
                                    style={{ width: `${updateState.progress}%` }}
                                />
                            </div>
                        </div>
                    </div>
                )}

                {updateState.status === 'downloaded' && (
                    <div className={styles.row}>
                        <div className={styles.col}>
                            <span>{t('Update ready')}</span>
                            <span className={styles.subtitle}>
                                {t('Version {version} has been downloaded.', { version: updateState.availableVersion || t('new') })}
                            </span>
                        </div>
                        <button
                            type="button"
                            className={styles.btnPrimary}
                            onClick={() => { void updateStore.installUpdate(); }}
                        >
                            {t('Restart and install')}
                        </button>
                    </div>
                )}
            </section>

            <div className={styles.section}>
                <h3 className={styles.sectionTitle}>{t('Maintenance')}</h3>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Clear App Cache')}</span>
                        <span className={styles.subtitle}>{t('Frees up local queue, session state and cached stream links.')}</span>
                    </div>
                    <button className={styles.btnSecondary} onClick={clearCache}>{t('Clear')}</button>
                </div>
                <div className={styles.row}>
                    <div className={styles.col}>
                        <span>{t('Log out from YouTube')}</span>
                        <span className={styles.subtitle}>{t('Deletes login cookies and restarts the app.')}</span>
                    </div>
                    <button className={styles.btnDanger} onClick={() => {
                        clearTokens();
                        onLogout();
                    }}>{t('Logout')}</button>
                </div>
            </div>
        </div>
        <YandexImportModal isOpen={yandexModalOpen} onClose={() => setYandexModalOpen(false)} />
        <SpotifyImportModal isOpen={spotifyModalOpen} onClose={() => setSpotifyModalOpen(false)} />
        <ScEnableModal isOpen={scEnableModalOpen} onClose={handleScEnableModal} />
        </>
    );
};
