import React from 'react';
import { LucideIcon } from 'lucide-react';
import type { DeckIconProps } from './DeckIcons';
import styles from './Icon.module.css';

export type IconComponent = LucideIcon | React.ComponentType<DeckIconProps>;

interface IconProps {
  icon: IconComponent;
  size?: number;
  className?: string;
  color?: string;
}

/**
 * Atom: Icon
 * A wrapper for Lucide icons to ensure consistent sizing and styling.
 */
export const Icon: React.FC<IconProps> = ({ 
  icon: IconComp, 
  size = 18, 
  className,
  color = 'currentColor' 
}) => {
  return (
    <IconComp 
      size={size} 
      className={`${styles.icon} ${className || ''}`} 
      color={color}
      stroke={color}
    />
  );
};
