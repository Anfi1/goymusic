import React, { useState, useEffect, useRef, useCallback } from 'react';
import { createPortal } from 'react-dom';
import { Virtuoso } from 'react-virtuoso';
import { yandexImportStreaming } from '../../api/yt';
import { YandexTrackRow, YandexTrackItem } from './YandexTrackRow';
import { useT } from '../../i18n';
import styles from './YandexImportModal.module.css';

type Stage = 'idle' | 'running' | 'done' | 'failed';

interface YandexImportModalProps {
    isOpen: boolean;
    onClose: () => void;
}

export const YandexImportModal: React.FC<YandexImportModalProps> = ({ isOpen, onClose }) => {
    const t = useT();
    const [token, setToken] = useState('');
    const [stage, setStage] = useState<Stage>('idle');
    const [tracks, setTracks] = useState<YandexTrackItem[]>([]);
    const [total, setTotal] = useState(0);
    const [matched, setMatched] = useState(0);
    const [notFound, setNotFound] = useState(0);
    const [error, setError] = useState('');
    const [resumeIndex, setResumeIndex] = useState(0);

    const unlistenRef = useRef<(() => void) | null>(null);
    const abortControllerRef = useRef<AbortController | null>(null);
    const processedRef = useRef(0);
    const pausedRef = useRef(false);

    useEffect(() => {
        if (!isOpen) return;
        return () => { unlistenRef.current?.(); abortControllerRef.current?.abort(); };
    }, [isOpen]);

    const renderItem = useCallback((index: number, track: YandexTrackItem) => (
        <YandexTrackRow track={track} index={index} />
    ), []);

    if (!isOpen) return null;

    const handleStart = async (startIndex: number = 0) => {
        setStage('running');
        setError('');
        processedRef.current = startIndex;
        if (startIndex === 0) {
            setTracks([]);
            setTotal(0);
            setMatched(0);
            setNotFound(0);
        }

        const controller = new AbortController();
        abortControllerRef.current = controller;

        const unlisten = (window as any).bridge.onPyEvent((msg: any) => {
            if (msg.event === 'yandex_import_total') {
                setTotal(msg.total);
            } else if (msg.event === 'yandex_track_done') {
                processedRef.current += 1;
                setTracks(prev => [...prev, {
                    title: msg.title || '',
                    artist: msg.artist || '',
                    durationMs: msg.durationMs ?? null,
                    status: msg.status,
                }]);
                if (msg.status === 'matched') setMatched(prev => prev + 1);
                else setNotFound(prev => prev + 1);
            }
        });
        unlistenRef.current = unlisten;

        try {
            await yandexImportStreaming(token.trim(), startIndex, controller.signal);
            if (!pausedRef.current) setStage('done');
        } catch (e: unknown) {
            if (!pausedRef.current) {
                const msg = e instanceof Error ? e.message : t('Import failed');
                const count = (e as any).processedCount ?? processedRef.current;
                setError(msg);
                setResumeIndex(count);
                setStage('failed');
            }
        } finally {
            pausedRef.current = false;
            unlistenRef.current?.();
            unlistenRef.current = null;
            abortControllerRef.current = null;
        }
    };

    const handlePause = () => {
        pausedRef.current = true;
        // Snapshot resume index before unlisten (no more events after this)
        setResumeIndex(processedRef.current);
        setError('');
        setStage('failed');
        unlistenRef.current?.();
        unlistenRef.current = null;
        abortControllerRef.current?.abort();
    };

    const handleClose = () => {
        if (stage === 'running') return;
        unlistenRef.current?.();
        unlistenRef.current = null;
        setStage('idle');
        setToken('');
        setTracks([]);
        setError('');
        setTotal(0);
        setMatched(0);
        setNotFound(0);
        setResumeIndex(0);
        onClose();
    };

    const progress = total > 0 ? Math.round((tracks.length / total) * 100) : 0;

    return createPortal(
        <div className={styles.overlay} onClick={handleClose}>
            <div className={styles.modal} onClick={e => e.stopPropagation()}>
                <h3 className={styles.title}>{t('Import from Yandex Music')}</h3>

                {stage === 'idle' && (
                    <p className={styles.subtitle}>
                        {t('Paste your Yandex Music token. Liked tracks will be searched on YouTube Music and liked if artist + title match at 90%.')}
                    </p>
                )}

                {(stage === 'idle' || stage === 'failed') && (
                    <div className={styles.inputRow}>
                        <input
                            className={styles.input}
                            type="password"
                            placeholder={t('Yandex Music token')}
                            value={token}
                            onChange={e => setToken(e.target.value)}
                            onKeyDown={e => e.key === 'Enter' && stage === 'idle' && handleStart(0)}
                        />
                        <button
                            className={styles.btnPrimary}
                            onClick={() => handleStart(0)}
                            disabled={!token.trim()}
                        >
                            {t('Import')}
                        </button>
                    </div>
                )}

                {(stage === 'running' || stage === 'done' || stage === 'failed') && (
                    <div className={styles.progressSection}>
                        <div className={styles.progressBar}>
                            <div
                                className={styles.progressFill}
                                style={{ width: `${stage === 'done' ? 100 : progress}%` }}
                            />
                        </div>
                        <div className={styles.progressLabel}>
                            {stage === 'done'
                                ? t('Import complete')
                                : total > 0
                                    ? `${tracks.length} / ${total}`
                                    : t('Connecting...')}
                        </div>
                        <div className={styles.counters}>
                            <span className={styles.matched}>✓ {t('{count} matched', { count: matched })}</span>
                            <span className={styles.notFound}>✗ {t('{count} not found', { count: notFound })}</span>
                        </div>
                    </div>
                )}

                {tracks.length > 0 && (
                    <div className={styles.trackList}>
                        <Virtuoso
                            style={{ height: 280 }}
                            data={tracks}
                            itemContent={renderItem}
                            followOutput="smooth"
                        />
                    </div>
                )}

                {error && <p className={styles.errorText}>{error}</p>}

                <div className={styles.actions}>
                    {stage === 'running' && (
                        <button className={styles.btnSecondary} onClick={handlePause}>
                            {t('Pause')}
                        </button>
                    )}
                    {stage === 'failed' && resumeIndex > 0 && (
                        <button className={styles.btnPrimary} onClick={() => handleStart(resumeIndex)}>
                            {t('Resume from {index}', { index: resumeIndex })}
                        </button>
                    )}
                    <button
                        className={styles.btnSecondary}
                        onClick={handleClose}
                        disabled={stage === 'running'}
                    >
                        {stage === 'done' ? t('Close') : t('Cancel')}
                    </button>
                </div>
            </div>
        </div>,
        document.body
    );
};
