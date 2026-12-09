import React, { useState, useCallback, useMemo, memo, useEffect, useRef } from 'react';
import { useInfiniteQuery, useQueryClient } from '@tanstack/react-query';
import { getHomeSections, getAlbum, getPlaylistTracks, sendFeedback } from '../../api/yt';
import { player } from '../../api/player';
import { MediaCard } from '../molecules/MediaCard';
import { MediaCardSkeleton } from '../molecules/MediaCardSkeleton';
import { Carousel } from '../molecules/Carousel';
import { Skeleton } from '../atoms/Skeleton';
import {
  Pin, PinOff, Trash2, Play,
  ListMusic, Mic2, Disc, Library, Music2, Zap, LayoutGrid, RefreshCw,
  ChevronRight
} from 'lucide-react';
import { ContextMenu, ContextMenuItem } from '../molecules/ContextMenu';
import { useToast } from '../atoms/Toast';
import { orderHomeShelves, shouldSeekHomeShelves, nextHomeContinuation } from '../../utils/homeShelves';
import { ActiveView } from '../../types';
import { isYandexEnabled } from '../../api/yandex';
import { getHomeSource, setHomeSource, HomeSource } from '../../api/homeSource';
import { HomeSourceToggle } from '../atoms/HomeSourceToggle';
import { YandexHomeView } from './YandexHomeView';
import { useT } from '../../i18n';
import styles from './HomeView.module.css';

const getSectionIcon = (category: string | undefined, isListenAgain: boolean) => {
  if (isListenAgain) return Zap;
  switch (category?.toLowerCase()) {
    case 'artist': return Mic2;
    case 'album': return Disc;
    case 'playlist': return Library;
    case 'song': return Music2;
    default: return LayoutGrid;
  }
};

// Маппинг заголовков секций для интерактивной навигации по клику
interface SectionNavTarget {
  keywords: string[];
  targetView: ActiveView;
  tooltip: string;
}

const SECTION_NAV_TARGETS: SectionNavTarget[] = [
  {
    keywords: ['new releases', 'новые релизы', 'новинки'],
    targetView: { type: 'new-releases' },
    tooltip: 'Open New Releases',
  },
  {
    keywords: ['from your library', 'из вашей библиотеки', 'ваша библиотека', 'библиотека', 'library'],
    targetView: { type: 'library' },
    tooltip: 'Open Library',
  },
];

function getSectionNavTarget(title: string | null): SectionNavTarget | null {
  if (!title) return null;
  const lower = title.toLowerCase();
  for (const nav of SECTION_NAV_TARGETS) {
    if (nav.keywords.some(k => lower.includes(k))) {
      return nav;
    }
  }
  return null;
}

// An initial preview, not a prediction of the personalized feed or its length.
const HomeSkeleton = () => (
  <>
    {(['card', 'row'] as const).map(variant => {
      const rows = variant === 'row';
      return (
        <section key={variant} className={`${styles.section} ${styles.pendingShelf}`} data-home-placeholder={variant} aria-hidden="true" inert>
          <div className={styles.sectionHeader}>
            <h2 className={`${styles.sectionTitle} ${styles.pendingTitle}`}>
              <Skeleton width={rows ? '5em' : '7em'} height=".65em" />
            </h2>
          </div>
          <div className={`${rows ? styles.songGrid : styles.horizontalScroll} ${styles.pendingItems}`}>
            {Array.from({ length: rows ? 12 : 6 }, (_, i) => (
              <MediaCardSkeleton key={i} variant={variant} className={rows ? styles.songCard : styles.card} />
            ))}
          </div>
        </section>
      );
    })}
  </>
);

export const HomeView: React.FC<{
  onSelectArtist: (id: string) => void;
  onSelectAlbum: (id: string) => void;
  onSelectPlaylist: (id: string, title: string) => void;
  onSelectGenre: (genreId: string, title: string) => void;
  onSelectView?: (view: ActiveView) => void;
}> = memo(({ onSelectArtist, onSelectAlbum, onSelectPlaylist, onSelectGenre, onSelectView }) => {
  const t = useT();
  const queryClient = useQueryClient();
  const { showToast } = useToast();
  const [contextMenu, setContextMenu] = useState<{ x: number, y: number, item: any } | null>(null);
  const sentinelRef = useRef<HTMLDivElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const [homeSource, setHomeSourceState] = useState<HomeSource>(getHomeSource());
  const [yandexEnabled, setYandexEnabledState] = useState<boolean>(isYandexEnabled());
  const yandexMode = homeSource === 'yandex' && yandexEnabled;
  const handleSourceChange = useCallback((v: HomeSource) => { setHomeSource(v); setHomeSourceState(v); }, []);
  useEffect(() => {
    const onChange = (e: Event) => setHomeSourceState((e as CustomEvent).detail.source);
    const onYandex = (e: Event) => setYandexEnabledState(!!(e as CustomEvent).detail?.enabled);
    window.addEventListener('home-source-changed', onChange);
    window.addEventListener('yandex-enabled-changed', onYandex);
    return () => {
      window.removeEventListener('home-source-changed', onChange);
      window.removeEventListener('yandex-enabled-changed', onYandex);
    };
  }, []);

  const {
    data,
    isLoading,
    isError,
    isFetching,
    isFetchingNextPage,
    hasNextPage,
    fetchNextPage,
  } = useInfiniteQuery({
    queryKey: ['home-sections'],
    queryFn: ({ pageParam }: { pageParam: string | null }) => getHomeSections(pageParam),
    initialPageParam: null as string | null,
    getNextPageParam: (page, _pages, _param, params) => nextHomeContinuation(page.continuation, params),
    staleTime: 60 * 60 * 1000,
  });

  // Keep already-loaded shelves visible while the two pinned slots are discovered.
  const sections = useMemo(() => orderHomeShelves(data?.pages ?? []), [data]);
  const pagesLoaded = data?.pages.length ?? 0;
  const seeking = shouldSeekHomeShelves(pagesLoaded, sections);
  const emptyPage = data?.pages[pagesLoaded - 1]?.sections.length === 0;

  useEffect(() => {
    if (!yandexMode && seeking && hasNextPage && !isFetching && !isError) {
      void fetchNextPage({ cancelRefetch: false });
    }
  }, [yandexMode, seeking, hasNextPage, isFetching, isError, fetchNextPage, pagesLoaded]);

  // After discovery, only fetch as the listener approaches the bottom. An empty
  // page (or failed request) must not leave a visible sentinel fetching forever.
  useEffect(() => {
    if (yandexMode || seeking || emptyPage || isError || isFetching || !hasNextPage
        || !sentinelRef.current || !containerRef.current) return;
    const observer = new IntersectionObserver(([entry]) => {
      if (entry.isIntersecting) void fetchNextPage({ cancelRefetch: false });
    }, { root: containerRef.current, rootMargin: '0px 0px 700px 0px' });
    observer.observe(sentinelRef.current);
    return () => observer.disconnect();
  }, [yandexMode, seeking, emptyPage, isError, isFetching, hasNextPage, fetchNextPage, pagesLoaded]);

  const handlePlayClick = useCallback(async (item: any) => {
    const type = item.type?.toLowerCase();
    if (type === 'song') {
      player.playSingle(item);
    } else if (type === 'album') {
      const albumData = await getAlbum(item.id);
      if (albumData?.tracks?.length) {
        player.playTrackList(albumData.tracks, 0, item.id, 'album', albumData.audioPlaylistId);
      }
    } else if (type === 'playlist') {
      const result = await getPlaylistTracks(item.id);
      if (result.tracks?.length) {
        player.playTrackList(result.tracks, 0, item.id, 'playlist');
      }
    }
  }, []);

  const handleFeedback = useCallback(async (token: string, action: 'pin' | 'unpin' | 'remove', itemTitle: string) => {
    setContextMenu(null);
    try {
      const success = await sendFeedback(token);
      if (success) {
        await queryClient.resetQueries({ queryKey: ['home-sections'] });
        const msgKey =
          action === 'pin'
            ? 'Pinned "{title}"'
            : action === 'unpin'
              ? 'Unpinned "{title}"'
              : 'Removed "{title}"';
        showToast(t(msgKey, { title: itemTitle }), 'success');
      }
    } catch { showToast(t('Action failed'), 'error'); }
  }, [queryClient, showToast, t]);

  const handleContextMenu = useCallback((e: React.MouseEvent, item: any) => {
    e.preventDefault();
    setContextMenu({ x: e.clientX, y: e.clientY, item });
  }, []);

  const handleItemClick = useCallback((item: any) => {
    const type = item.type?.toLowerCase();
    if (type === 'artist') onSelectArtist(item.id);
    else if (type === 'album') onSelectAlbum(item.id);
    else if (type === 'playlist') onSelectPlaylist(item.id, item.title);
    else if (type === 'song' && item.albumId) onSelectAlbum(item.albumId);
  }, [onSelectArtist, onSelectAlbum, onSelectPlaylist]);

  const menuItems: ContextMenuItem[] = useMemo(() => {
    if (!contextMenu) return [];
    const item = contextMenu.item;
    const items: ContextMenuItem[] = [{ label: t('Play Now'), icon: Play, onClick: () => handlePlayClick(item) }];
    if (item.albumId) items.push({ label: t('Go to Album'), icon: ListMusic, onClick: () => onSelectAlbum(item.albumId) });
    if (item.playlistId) items.push({ label: t('Go to Playlist'), icon: ListMusic, onClick: () => onSelectPlaylist(item.playlistId, item.title) });
    const tokens = item.menu_tokens;
    if (tokens) {
      if (item.isPinned && tokens.unpin) items.push({ label: t('Unpin'), icon: PinOff, onClick: () => handleFeedback(tokens.unpin!, 'unpin', item.title) });
      else if (!item.isPinned && tokens.pin) items.push({ label: t('Pin'), icon: Pin, onClick: () => handleFeedback(tokens.pin!, 'pin', item.title) });
      if (tokens.notInterested) items.push({ label: t('Not Interested'), icon: Trash2, isDanger: true, onClick: () => handleFeedback(tokens.notInterested!, 'remove', item.title) });
    }
    return items;
  }, [contextMenu, handlePlayClick, onSelectAlbum, onSelectPlaylist, handleFeedback, t]);

  // Переключатель в углу: YT-главная <-> Yandex-главная (волна + новинки).
  // Видна только когда интеграция включена в настройках; выбор сохраняется
  // (ytm-home-source) и общий с New Releases / Коллекциями.
  const yandexToggle = yandexEnabled ? (
    <div className={styles.sourceToggle}>
      <HomeSourceToggle value={homeSource} onChange={handleSourceChange} />
    </div>
  ) : null;

  if (yandexMode) {
    return (
      <YandexHomeView sourceToggle={yandexToggle} onSelectAlbum={onSelectAlbum} onSelectPlaylist={onSelectPlaylist} onSelectArtist={onSelectArtist} onSelectGenre={onSelectGenre} />
    );
  }

  return (
    <div ref={containerRef} className={`${styles.container} deck-scroll`} aria-busy={isLoading}>
      {yandexToggle}
      {isLoading && <HomeSkeleton />}
      {isError && sections.length === 0 && <p className={styles.feedError}>{t('Failed to load home feed.')}</p>}
      {sections.map(({ section, role, feedIndex }, idx) => {
        const Icon = getSectionIcon(section.category, role === 'listen-again');
        const isSongGrid = section.category === 'song';
        const navTarget = getSectionNavTarget(section.title);

        return (
          <section
            key={`${feedIndex}-${section.title}`}
            className={`${styles.section} ${isSongGrid ? styles.songSection : ''}`}
          >
            <div className={styles.sectionHeader}>
              <div 
                className={`${styles.sectionTitleWrapper} ${navTarget ? styles.clickableTitle : ''}`}
                onClick={navTarget ? () => onSelectView?.(navTarget.targetView) : undefined}
                title={navTarget ? t(navTarget.tooltip) : undefined}
              >
                <Icon size={20} className={styles.sectionIcon} />
                <h2 className={styles.sectionTitle}>
                  {section.title}
                  {navTarget && <ChevronRight size={20} className={styles.titleChevron} />}
                </h2>
              </div>
              {idx === 0 && isFetching && !isFetchingNextPage && (
                <div className={styles.updatingBadge}>
                  <RefreshCw size={10} className={styles.spinIcon} />
                  {t('Updating')}
                </div>
              )}
            </div>
            <Carousel
              items={section.contents}
              containerClassName={isSongGrid ? styles.songGrid : styles.horizontalScroll}
              scrollBtnClassName={styles.carouselArrow}
              renderItem={(item) => (
                <MediaCard
                  key={item.id}
                  {...item}
                  className={isSongGrid ? styles.songCard : styles.card}
                  variant={isSongGrid ? 'row' : 'card'}
                  onClick={() => handleItemClick(item)}
                  onPlayClick={() => handlePlayClick(item)}
                  onArtistClick={onSelectArtist}
                  onContextMenu={(e) => handleContextMenu(e, item)}
                />
              )}
            />
          </section>
        );
      })}

      {hasNextPage && ((emptyPage && !seeking) || isError
        ? <button disabled={isFetching} onClick={() => void fetchNextPage({ cancelRefetch: false })}>{t('Load more')}</button>
        : <div ref={sentinelRef} style={{ height: 1 }} />)}

      {contextMenu && <ContextMenu x={contextMenu.x} y={contextMenu.y} items={menuItems} onClose={() => setContextMenu(null)} />}
    </div>
  );
});
