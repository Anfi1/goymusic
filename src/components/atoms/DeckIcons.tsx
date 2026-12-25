import React from 'react';

export interface DeckIconProps {
  size?: number;
  className?: string;
  color?: string;
  fill?: string;
  stroke?: string;
}

const ZAP_PATH =
  'M13 2.5 4.2 13.2a.8.8 0 0 0 .62 1.3H11l-1 7 9.8-10.7a.8.8 0 0 0-.6-1.3H13l1-7Z';

const HEART_PATH =
  'M19 14c1.49-1.46 3-3.21 3-5.5A5.5 5.5 0 0 0 16.5 3c-1.76 0-3 .5-4.5 2-1.5-1.5-2.74-2-4.5-2A5.5 5.5 0 0 0 2 8.5c0 2.3 1.5 4.05 3 5.5l7 7Z';

// Классический домик со свесами крыши и открытым дверным проемом снизу (единые габариты 2..22 для контура и заливки)
export const HomeOutlineIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: 'none', stroke: color, strokeWidth: 1.85 }} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="m3 11.5 9-8.5 9 8.5" />
    <path d="M5 10.5V20a1 1 0 0 0 1 1h3.5v-6a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v6H18a1 1 0 0 0 1-1v-9.5" />
  </svg>
);

export const HomeSolidIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: color, stroke: 'none' }} aria-hidden="true">
    <path d="M12.71 2.29a1 1 0 0 0-1.42 0l-9 9A1 1 0 0 0 3 13h1v7a2 2 0 0 0 2 2h3.5a.5.5 0 0 0 .5-.5V15a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1v6.5a.5.5 0 0 0 .5.5H18a2 2 0 0 0 2-2v-7h1a1 1 0 0 0 .71-1.71l-9-9Z" />
  </svg>
);

export const ZapOutlineIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: 'none', stroke: color, strokeWidth: 1.85 }} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d={ZAP_PATH} />
  </svg>
);

export const ZapSolidIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: color, stroke: color, strokeWidth: 1.85 }} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d={ZAP_PATH} />
  </svg>
);

export const HeartOutlineIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: 'none', stroke: color, strokeWidth: 1.85 }} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d={HEART_PATH} />
  </svg>
);

export const HeartSolidIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: color, stroke: color, strokeWidth: 1.85 }} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d={HEART_PATH} />
  </svg>
);

export const HardDriveOutlineIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: 'none', stroke: color, strokeWidth: 1.85 }} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <line x1="22" x2="2" y1="12" y2="12" />
    <path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z" />
    <line x1="6" x2="6.01" y1="16" y2="16" />
    <line x1="10" x2="10.01" y1="16" y2="16" />
  </svg>
);

export const HardDriveSolidIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: color, stroke: 'none' }} aria-hidden="true">
    <path
      fillRule="evenodd"
      clipRule="evenodd"
      d="M7.24 4a2 2 0 0 0-1.79 1.11L2.27 11.45h19.46l-3.18-6.34A2 2 0 0 0 16.76 4H7.24ZM2 13v5a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-5H2Zm4 2a1.2 1.2 0 1 0 0 2.4 1.2 1.2 0 0 0 0-2.4Zm4 0a1.2 1.2 0 1 0 0 2.4 1.2 1.2 0 0 0 0-2.4Z"
    />
  </svg>
);

export const AudioLinesOutlineIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: 'none', stroke: color, strokeWidth: 1.85 }} strokeLinecap="round" aria-hidden="true">
    <path d="M3 10v4" />
    <path d="M7.5 6.5v11" />
    <path d="M12 3.5v17" />
    <path d="M16.5 7.5v9" />
    <path d="M21 10v4" />
  </svg>
);

export const AudioLinesActiveIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: color, stroke: 'none' }} aria-hidden="true">
    <rect x="2" y="9" width="2.8" height="6" rx="1.4" />
    <rect x="6.3" y="5.5" width="2.8" height="13" rx="1.4" />
    <rect x="10.6" y="2.8" width="2.8" height="18.4" rx="1.4" />
    <rect x="14.9" y="6.5" width="2.8" height="11" rx="1.4" />
    <rect x="19.2" y="9" width="2.8" height="6" rx="1.4" />
  </svg>
);

export const HistoryOutlineIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: 'none', stroke: color, strokeWidth: 1.85 }} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" />
    <path d="M3 3v5h5" />
    <path d="M12 7v5l3.5 2" />
  </svg>
);

export const HistoryActiveIcon: React.FC<DeckIconProps> = ({ size = 18, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: 'none', stroke: color, strokeWidth: 2.5 }} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="M3.4 12.2a8.8 8.8 0 1 0 2.5-6.4L3.5 8.1" />
    <path d="M3 3.2v5.3h5.3Z" style={{ fill: color, stroke: color, strokeWidth: 1.4 }} />
    <path d="M12 7.2v4.8l3.5 2" />
  </svg>
);

// Цельнозалитые глифы управления воспроизведением для Deck PlayerBar.
// Точная вертикальная симметрия относительно y=12.0 и оптический центр x=12.0 внутри круга.
export const SkipBackSolidIcon: React.FC<DeckIconProps> = ({ size = 20, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: color, stroke: 'none' }} aria-hidden="true">
    <rect x="3.5" y="3.5" width="2.8" height="17" rx="1.2" />
    <path d="M20.5 5.2 Q20.5 3.6 19.1 4.5 L9.2 10.9 Q7.8 12.0 9.2 13.1 L19.1 19.5 Q20.5 20.4 20.5 18.8 Z" />
  </svg>
);

export const SkipForwardSolidIcon: React.FC<DeckIconProps> = ({ size = 20, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: color, stroke: 'none' }} aria-hidden="true">
    <rect x="17.7" y="3.5" width="2.8" height="17" rx="1.2" />
    <path d="M3.5 5.2 Q3.5 3.6 4.9 4.5 L14.8 10.9 Q16.2 12.0 14.8 13.1 L4.9 19.5 Q3.5 20.4 3.5 18.8 Z" />
  </svg>
);

export const PlaySolidIcon: React.FC<DeckIconProps> = ({ size = 22, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: color, stroke: 'none' }} aria-hidden="true">
    <path d="M6.8 4.0 Q6.8 2.1 8.5 3.1 L20.7 10.7 Q22.4 12.0 20.7 13.3 L8.5 20.9 Q6.8 21.9 6.8 20.0 Z" />
  </svg>
);

export const PauseSolidIcon: React.FC<DeckIconProps> = ({ size = 22, className, color = 'currentColor' }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" className={className} style={{ fill: color, stroke: 'none' }} aria-hidden="true">
    <rect x="4.8" y="2.6" width="5.2" height="18.8" rx="1.6" />
    <rect x="14.0" y="2.6" width="5.2" height="18.8" rx="1.6" />
  </svg>
);
