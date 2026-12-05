import React from 'react';
import { createPortal } from 'react-dom';
import { useT } from '../../i18n';
import styles from './ScEnableModal.module.css';

interface ScEnableModalProps {
    isOpen: boolean;
    onClose: (enable: boolean) => void;
}

export const ScEnableModal: React.FC<ScEnableModalProps> = ({ isOpen, onClose }) => {
    const t = useT();
    if (!isOpen) return null;

    return createPortal(
        <div className={styles.overlay} onClick={() => onClose(false)}>
            <div className={styles.modal} onClick={(e) => e.stopPropagation()}>
                <h3 className={styles.title}>{t('SoundCloud: Mirror Liked Songs')}</h3>
                <p className={styles.subtitle}>
                    {t('A local mirror of your liked tracks is required for SoundCloud integration to work correctly. It enables like status display in radio, search and recommendations, and sorts Liked Songs by album. All data stays on your device.')}
                </p>
                <div className={styles.actions}>
                    <button
                        className={styles.btnSecondary}
                        onClick={() => onClose(false)}
                    >{t('Cancel')}</button>
                    <button
                        className={styles.btnPrimary}
                        onClick={() => onClose(true)}
                    >{t('Enable')}</button>
                </div>
            </div>
        </div>,
        document.body
    );
};
