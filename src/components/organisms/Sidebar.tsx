import React, { useState, useRef, useEffect, memo, useCallback } from 'react';
import { Settings, LogOut, PanelLeftClose, PanelLeftOpen, User as UserIcon, ChevronDown, Music, Plus, History, Home, Heart, Library, Zap, Radio, AudioLines, HardDrive } from 'lucide-react';
import {
  HomeOutlineIcon,
  HomeSolidIcon,
  ZapOutlineIcon,
  ZapSolidIcon,
  HeartOutlineIcon,
  HeartSolidIcon,
  HardDriveOutlineIcon,
  HardDriveSolidIcon,
  AudioLinesOutlineIcon,
  AudioLinesActiveIcon,
  HistoryOutlineIcon,
  HistoryActiveIcon,
} from '../atoms/DeckIcons';
import { NavLink } from '../molecules/NavLink';
import { IconButton } from '../atoms/IconButton';
import { YTMPlaylist, YTMUser, createPlaylist } from '../../api/yt';
import { player } from '../../api/player';
import { ActiveView } from '../../types';
import { LOCAL_PLAYLIST_ID } from '../../api/localOverrides';
import { Skeleton } from '../atoms/Skeleton';
import { LazyImage } from '../atoms/LazyImage';
import { useToast } from '../atoms/Toast';
import { useQueryClient } from '@tanstack/react-query';
import { PlaylistContextMenu, PlaylistContextMenuRef } from './PlaylistContextMenu';
import { InputDialog } from '../molecules/InputDialog';
import { useI18n, useT } from '../../i18n';
import sidebarStyles from './Sidebar.module.css';

interface SidebarProps {
  collapsed: boolean;
  deck: boolean;
  onToggleCollapse: () => void;
  immersive?: boolean;
  playlists?: YTMPlaylist[];
  activePlaylistId?: string | null;
  onSelectView?: (view: ActiveView) => void;
  isAuthenticated?: boolean;
  isInitializing?: boolean;
  onLogout?: () => void;
  user?: YTMUser | null;
  className?: string;
  activeViewType?: string;
}

const nyanClip = 'https://us-tuna-sounds-files.voicemod.net/d991f515-a251-4ab6-b4de-b75c566127f9-1659582305102.mp3';

function useHomeLogoAction(onSelectView: SidebarProps['onSelectView'], activeViewType?: string) {
  const clicks = useRef({ count: 0, last: 0 });
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const stopTimeoutRef = useRef<number | undefined>(undefined);

  useEffect(() => () => {
    window.clearTimeout(stopTimeoutRef.current);
    if (audioRef.current) {
      audioRef.current.onloadedmetadata = null;
      audioRef.current.pause();
    }
  }, []);

  return useCallback(() => {
    if (activeViewType === 'home') {
      const now = performance.now();
      const count = now - clicks.current.last < 1000 ? clicks.current.count + 1 : 1;
      clicks.current = { count: count % 4, last: now };
      if (count === 4) {
        if (!audioRef.current) {
          audioRef.current = new Audio(nyanClip);
        }
        
        const audio = audioRef.current;
        audio.volume = player.volume / 100;

        const startPlayback = () => {
          const duration = audio.duration || 10;
          const startTime = Math.random() * Math.max(0, duration - 3.5);
          audio.currentTime = startTime;
          audio.play().catch(e => console.error('[easter-egg] Playback failed:', e));

          window.clearTimeout(stopTimeoutRef.current);
          stopTimeoutRef.current = window.setTimeout(() => {
            audio.pause();
          }, 3500);
        };

        if (audio.readyState >= 1) {
          startPlayback();
        } else {
          audio.onloadedmetadata = startPlayback;
          audio.load();
        }
      }
    }

    onSelectView?.({ type: 'home' });
  }, [onSelectView, activeViewType]);
}

const SidebarHeader = memo(({
  collapsed,
  deck,
  onToggleCollapse,
  onSelectView,
  activeViewType,
}: {
  collapsed: boolean;
  deck: boolean;
  onToggleCollapse: () => void;
  onSelectView: SidebarProps['onSelectView'];
  activeViewType?: string;
}) => {
  const t = useT();
  const onLogoClick = useHomeLogoAction(onSelectView, activeViewType);
  return (
    <div className={sidebarStyles.header}>
      <button
        type="button"
        className={sidebarStyles.toggleBtn}
        onClick={onToggleCollapse}
        aria-label={collapsed ? t('Expand Sidebar') : t('Collapse Sidebar')}
        aria-expanded={!collapsed}
        data-tooltip={collapsed ? t('Expand Sidebar') : t('Collapse Sidebar')}
      >
        {collapsed ? <PanelLeftOpen size={18} /> : <PanelLeftClose size={18} />}
      </button>
      {(!collapsed || deck) && (
        <h2 className={sidebarStyles.logo}>
          <button
            type="button"
            className={sidebarStyles.logoButton}
            onClick={onLogoClick}
            aria-label="GoyMusic"
          >
            {collapsed ? 'G' : 'GoyMusic'}
          </button>
        </h2>
      )}
    </div>
  );
});

const UserProfileSection = memo(({ 
  user, 
  collapsed, 
  onSelectView, 
  onLogout 
}: { 
  user?: YTMUser | null, 
  collapsed: boolean, 
  onSelectView?: (view: ActiveView) => void, 
  onLogout?: () => void 
}) => {
  const t = useT();
  const [showUserMenu, setShowUserMenu] = useState(false);
  const userMenuRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const handleClickOutside = (event: MouseEvent) => {
      if (userMenuRef.current && !userMenuRef.current.contains(event.target as Node)) {
        setShowUserMenu(false);
      }
    };
    document.addEventListener('mousedown', handleClickOutside);
    return () => document.removeEventListener('mousedown', handleClickOutside);
  }, []);

  const displayName = !user?.name || user.name === 'Account' ? t('Account') : user.name;

  return (
    <div className={`${sidebarStyles.userProfile} ${collapsed ? sidebarStyles.userProfileCollapsed : ''}`} ref={userMenuRef}>
      <button
        type="button"
        className={sidebarStyles.userTrigger}
        aria-label={displayName}
        aria-expanded={showUserMenu}
        onClick={() => setShowUserMenu(!showUserMenu)}
      >
        {user?.thumbUrl ? (
          <LazyImage 
            src={user.thumbUrl} 
            alt={t('Avatar')} 
            className={sidebarStyles.avatar}
          />
        ) : (
          <div className={sidebarStyles.avatarPlaceholder}>
            <UserIcon size={16} />
          </div>
        )}
        {!collapsed && (
          <>
            <span className={sidebarStyles.userName}>{displayName}</span>
            <ChevronDown size={14} className={`${sidebarStyles.chevron} ${showUserMenu ? sidebarStyles.chevronOpen : ''}`} />
          </>
        )}
      </button>

      {showUserMenu && (
        <div className={`${sidebarStyles.userMenu} ${collapsed ? sidebarStyles.userMenuCollapsed : ''}`}>
          <button 
            className={sidebarStyles.menuItem} 
            onClick={() => {
              onSelectView?.({ type: 'settings' });
              setShowUserMenu(false);
            }}
          >
            <Settings size={14} />
            {t('Settings')}
          </button>
          <div className={sidebarStyles.menuDivider} />
          <button onClick={onLogout} className={`${sidebarStyles.menuItem} ${sidebarStyles.logoutBtn}`}>
            <LogOut size={14} />
            {t('Sign Out')}
          </button>
        </div>
      )}
    </div>
  );
});

const PlaylistItem = memo(({ 
  playlist, 
  isActive, 
  collapsed, 
  deck,
  onSelectView,
  onContextMenu
}: { 
  playlist: YTMPlaylist, 
  isActive: boolean, 
  collapsed: boolean, 
  deck: boolean,
  onSelectView?: (view: ActiveView) => void,
  onContextMenu?: (e: React.MouseEvent, playlist: YTMPlaylist) => void
}) => {
  const handleClick = useCallback(() => {
    onSelectView?.({ type: 'playlist', playlistId: playlist.id, playlistTitle: playlist.title });
  }, [playlist.id, playlist.title, onSelectView]);

  const handleContextMenu = useCallback((e: React.MouseEvent) => {
    if (playlist.owned && playlist.id !== 'LM' && !playlist.id.startsWith('LRYR')) {
      onContextMenu?.(e, playlist);
    }
  }, [onContextMenu, playlist]);

  return (
    <div onContextMenu={handleContextMenu}>
      <NavLink
        icon={Music}
        thumbUrl={deck ? playlist.thumbUrl : undefined}
        label={collapsed ? '' : playlist.title}
        active={isActive}
        onClick={handleClick}
        tooltip={collapsed ? playlist.title : undefined}
      />
    </div>
  );
});

const PlaylistList = memo(({ 
  playlists, 
  activePlaylistId, 
  collapsed, 
  deck,
  isInitializing, 
  onSelectView,
  onContextMenu
}: { 
  playlists: YTMPlaylist[], 
  activePlaylistId?: string | null, 
  collapsed: boolean, 
  deck: boolean,
  isInitializing: boolean, 
  onSelectView?: (view: ActiveView) => void,
  onContextMenu?: (e: React.MouseEvent, playlist: YTMPlaylist) => void
}) => {
  if (isInitializing) {
    return (
      <>
        {Array.from({ length: 8 }).map((_, i) => (
          <div key={i} style={{ padding: '0.4rem 0.75rem' }}>
            <Skeleton width="100%" height={20} borderRadius={6} />
          </div>
        ))}
      </>
    );
  }

  // Filter out the system "Liked Music" (LM) playlist from the list
  const filteredPlaylists = playlists.filter(p => p.id !== 'LM');

  return (
    <>
      {filteredPlaylists.map(pl => (
        <PlaylistItem 
          key={pl.id}
          playlist={pl}
          isActive={activePlaylistId === pl.id}
          collapsed={collapsed}
          deck={deck}
          onSelectView={onSelectView}
          onContextMenu={onContextMenu}
        />
      ))}
    </>
  );
});

export const Sidebar: React.FC<SidebarProps> = memo(({
  collapsed,
  deck,
  onToggleCollapse,
  immersive = false,
  playlists = [],
  activePlaylistId,
  onSelectView,
  isAuthenticated,
  isInitializing,
  onLogout,
  user,
  className,
  activeViewType
}) => {
  const { lang, t } = useI18n();
  const { showToast } = useToast();
  const queryClient = useQueryClient();
  const playlistMenuRef = useRef<PlaylistContextMenuRef>(null);
  const [isPromptOpen, setIsPromptOpen] = useState(false);

  const handleCreatePlaylist = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    setIsPromptOpen(true);
  }, []);

  const onConfirmCreate = async (title: string) => {
    setIsPromptOpen(false);
    if (title.trim()) {
      const newId = await createPlaylist(title);
      if (newId) {
        showToast(t('Playlist "{title}" created', { title }), 'success');
        queryClient.invalidateQueries({ queryKey: ['library-playlists'] });
      } else {
        showToast(t('Failed to create playlist'), 'error');
      }
    }
  };

  const handlePlaylistContextMenu = useCallback((e: React.MouseEvent, playlist: YTMPlaylist) => {
    playlistMenuRef.current?.open(e, playlist);
  }, []);

  const handlePlaylistSelect = useCallback((playlist: YTMPlaylist) => {
    onSelectView?.({ type: 'playlist', playlistId: playlist.id, playlistTitle: playlist.title });
  }, [onSelectView]);

  const handleNavigateHome = useCallback(() => {
    onSelectView?.({ type: 'home' });
  }, [onSelectView]);

  const handleNavigateLiked = useCallback(() => {
    onSelectView?.({ type: 'playlist', playlistId: 'LM', playlistTitle: t('Liked Songs') });
  }, [onSelectView, t]);

  const handleNavigateHistory = useCallback(() => {
    onSelectView?.({ type: 'history' });
  }, [onSelectView]);

  const handleNavigateNewReleases = useCallback(() => {
    onSelectView?.({ type: 'new-releases' });
  }, [onSelectView]);

  const handleNavigateRadio = useCallback(() => {
    onSelectView?.({ type: 'radio' });
  }, [onSelectView]);

  const handleNavigateMyWave = useCallback(() => {
    onSelectView?.({ type: 'my-wave' });
  }, [onSelectView]);

  // Check if Liked Songs is active (either via dedicated type or via playlistId LM)
  const isLikedActive = activeViewType === 'liked' || activePlaylistId === 'LM';
  const likedLabel = lang === 'ru' ? t('Liked') : t('Liked Songs');
  const account = isAuthenticated && (
    <UserProfileSection user={user} collapsed={collapsed} onSelectView={onSelectView} onLogout={onLogout} />
  );

  return (
    <aside className={`${sidebarStyles.sidebar} ${collapsed ? sidebarStyles.collapsed : ''} ${immersive ? sidebarStyles.immersive : ''} ${className || ''}`}>
      <SidebarHeader
        collapsed={collapsed}
        deck={deck}
        onToggleCollapse={onToggleCollapse}
        onSelectView={onSelectView}
        activeViewType={activeViewType}
      />

      {!deck && account}

      <nav aria-label={t('Browse')} className={sidebarStyles.mainNav}>
        <NavLink
          icon={deck ? (activeViewType === 'home' ? HomeSolidIcon : HomeOutlineIcon) : Home}
          label={collapsed ? '' : t('Home')}
          active={activeViewType === 'home'}
          onClick={handleNavigateHome}
          tooltip={collapsed ? t('Home') : undefined}
        />
        <NavLink
          icon={deck ? (activeViewType === 'new-releases' ? ZapSolidIcon : ZapOutlineIcon) : Zap}
          label={collapsed ? '' : t('New Releases')}
          active={activeViewType === 'new-releases'}
          onClick={handleNavigateNewReleases}
          tooltip={collapsed ? t('New Releases') : undefined}
        />
        <NavLink
          icon={deck ? (isLikedActive ? HeartSolidIcon : HeartOutlineIcon) : Heart}
          label={collapsed ? '' : likedLabel}
          active={isLikedActive}
          onClick={handleNavigateLiked}
          tooltip={collapsed ? likedLabel : undefined}
        />
        <NavLink
          icon={deck ? (activePlaylistId === LOCAL_PLAYLIST_ID ? HardDriveSolidIcon : HardDriveOutlineIcon) : HardDrive}
          label={collapsed ? '' : t('Local')}
          active={activePlaylistId === LOCAL_PLAYLIST_ID}
          onClick={() => onSelectView?.({ type: 'playlist', playlistId: LOCAL_PLAYLIST_ID, playlistTitle: t('Local') })}
          tooltip={collapsed ? t('Local') : undefined}
        />
        <NavLink
          icon={deck ? (activeViewType === 'my-wave' ? AudioLinesActiveIcon : AudioLinesOutlineIcon) : AudioLines}
          label={collapsed ? '' : t('My Wave')}
          active={activeViewType === 'my-wave'}
          onClick={handleNavigateMyWave}
          tooltip={collapsed ? t('My Wave') : undefined}
        />
        <NavLink
          icon={Radio}
          label={collapsed ? '' : t('Radio')}
          active={activeViewType === 'radio'}
          onClick={handleNavigateRadio}
          tooltip={collapsed ? t('Radio') : undefined}
          hidden
        />
        <NavLink
          icon={deck ? (activeViewType === 'history' ? HistoryActiveIcon : HistoryOutlineIcon) : History}
          label={collapsed ? '' : t('History')}
          active={activeViewType === 'history'}
          onClick={handleNavigateHistory}
          tooltip={collapsed ? t('History') : undefined}
        />
      </nav>

      <div className={sidebarStyles.playlistSection}>
        <div className={sidebarStyles.sectionHeader}>
          <h3 className={sidebarStyles.sectionTitle}>
            <button
              type="button"
              className={sidebarStyles.collectionButton}
              onClick={() => onSelectView?.({ type: 'library' })}
              aria-label={t('Open Library')}
              aria-current={activeViewType === 'library' ? 'page' : undefined}
              title={t('Open Library')}
            >
              {collapsed ? <Library size={16} className={sidebarStyles.collectionIcon} /> : t('Collection')}
            </button>
          </h3>
          {!collapsed && (
            <IconButton 
              icon={Plus} 
              size={24} 
              iconSize={14} 
              onClick={handleCreatePlaylist} 
              title={t('Create Playlist')}
              className={sidebarStyles.addPlaylistBtn}
            />
          )}
        </div>
        
        {(!deck || !collapsed) && (
          <div className={sidebarStyles.scrollArea}>
            <nav aria-label={t('Playlists')} className={sidebarStyles.nav}>
              <PlaylistList
                playlists={playlists}
                activePlaylistId={activePlaylistId}
                collapsed={collapsed}
                deck={deck}
                isInitializing={!!isInitializing}
                onSelectView={onSelectView}
                onContextMenu={handlePlaylistContextMenu}
              />
            </nav>
          </div>
        )}
      </div>
      {deck && account}

      <PlaylistContextMenu 
        ref={playlistMenuRef} 
        onSelect={handlePlaylistSelect} 
        onNavigateHome={handleNavigateHome}
      />
      
      <InputDialog
        isOpen={isPromptOpen}
        title={t('Create New Playlist')}
        placeholder={t('Enter playlist title...')}
        onConfirm={onConfirmCreate}
        onCancel={() => setIsPromptOpen(false)}
      />
    </aside>
  );
});
