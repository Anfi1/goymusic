import React, { useEffect, useState } from 'react';
import { Icon, IconComponent } from '../atoms/Icon';
import styles from './NavLink.module.css';

interface NavLinkProps {
  icon?: IconComponent;
  thumbUrl?: string;
  label: string;
  active?: boolean;
  onClick?: () => void;
  tooltip?: string;
  hidden?: boolean;
}

/**
 * Molecule: NavLink
 * A navigation item for the sidebar with an icon and label.
 */
export const NavLink: React.FC<NavLinkProps> = React.memo(({
  icon,
  thumbUrl,
  label,
  active = false,
  onClick,
  tooltip,
  hidden
}) => {
  const [thumbFailed, setThumbFailed] = useState(false);

  useEffect(() => {
    setThumbFailed(false);
  }, [thumbUrl]);

  if (hidden) return null;
  const showThumb = Boolean(thumbUrl && thumbUrl.trim() && !thumbFailed);

  return (
    <button
      type="button"
      className={`${styles.container} ${active ? styles.active : ''} ${showThumb ? styles.withThumb : ''}`}
      aria-label={label || tooltip}
      aria-current={active ? 'page' : undefined}
      onClick={onClick}
      data-tooltip={tooltip || undefined}
    >
      {showThumb ? (
        <img
          src={thumbUrl}
          alt=""
          loading="lazy"
          className={styles.thumb}
          onError={() => setThumbFailed(true)}
        />
      ) : (
        icon && (
          <span className={styles.iconWrap}>
            <Icon icon={icon} size={18} className={styles.icon} />
          </span>
        )
      )}
      <span className={styles.label}>{label}</span>
    </button>
  );
});
