import React from 'react';
import { Download, RefreshCw, ArrowDownCircle } from 'lucide-react';
import { shouldShowUpdateBanner, updateStore, useUpdateState } from '../../api/updateStore';
import { useT } from '../../i18n';
import styles from './UpdateNotification.module.css';

export const UpdateNotification: React.FC = () => {
  const t = useT();
  const snapshot = useUpdateState();

  if (!shouldShowUpdateBanner(snapshot)) return null;

  const { status, availableVersion: version, progress } = snapshot;

  const handleDownload = () => {
    void updateStore.downloadUpdate();
  };

  const handleInstall = () => {
    void updateStore.installUpdate();
  };

  const handleDismiss = () => {
    updateStore.dismissBanner();
  };

  const versionToken = '__GM_VERSION__';
  const [versionBefore, versionAfter = ''] = t('Version {version} available', { version: versionToken }).split(versionToken);

  return (
    <div className={styles.updateBar}>
      <ArrowDownCircle size={18} className={styles.icon} />
      <div className={styles.text}>
        {status === 'available' && (
          <>{versionBefore}<span className={styles.version}>{version}</span>{versionAfter}</>
        )}
        {status === 'downloading' && (
          <>
            {t('Downloading... {progress}%', { progress })}
            <div className={styles.progressWrap} role="progressbar" aria-label={t('Downloading update')} aria-valuenow={progress}>
              <div className={styles.progressBar} style={{ width: `${progress}%` }} />
            </div>
          </>
        )}
        {status === 'downloaded' && (
          <>{t('Update downloaded. Restart to install')}</>
        )}
      </div>
      {status !== 'downloading' && <div className={styles.actions}>
        {status === 'available' && (
          <>
            <button className={`${styles.btn} ${styles.btnPrimary}`} aria-label={t('Download update')} onClick={handleDownload}>
              <Download size={14} />
            </button>
            <button className={`${styles.btn} ${styles.btnSecondary}`} onClick={handleDismiss}>
              {t('Later')}
            </button>
          </>
        )}
        {status === 'downloaded' && (
          <button className={`${styles.btn} ${styles.btnPrimary}`} aria-label={t('Install update')} onClick={handleInstall}>
            <RefreshCw size={14} />
          </button>
        )}
      </div>}
    </div>
  );
};
