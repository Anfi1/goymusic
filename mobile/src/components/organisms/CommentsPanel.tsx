import { useState } from 'react'
import { MessageSquare, ThumbsUp } from 'lucide-react'
import { Cover } from '../atoms/Cover'
import { EmptyState, ErrorState, LoadMore, Spinner } from '../atoms/Status'
import { useLoad, usePages } from '../../hooks/useLoad'
import { getComments, splitTimestamps } from '../../api/comments'
import { seek } from '../../api/player'
import type { Track } from '../../types'
import { t } from '../../i18n'
import styles from './CommentsPanel.module.css'

/** Текст с таймкодами: тап по 1:23 перематывает трек */
function RichText({ text }: { text: string }) {
  return (
    <>
      {splitTimestamps(text).map((p, i) => typeof p === 'string'
        ? p
        : <button key={i} className={styles.stamp} onClick={e => { e.stopPropagation(); seek(p.seconds) }}>{p.label}</button>)}
    </>
  )
}

export function CommentsPanel({ track }: { track: Track }) {
  const data = useLoad(`comments:${track.videoId}`, () => getComments(track.videoId))
  const { items, hasMore, busy, failed, loadMore } = usePages(data.data?.comments)
  const [expanded, setExpanded] = useState(false)
  const description = data.data?.description

  return (
    <div className={styles.panel} data-scroll>
      {data.loading && <Spinner />}
      {data.error && <ErrorState message={data.error} onRetry={data.reload} />}
      {description && (
        <div className={`${styles.description} ${expanded ? styles.expanded : ''}`} onClick={() => setExpanded(e => !e)}>
          <span><RichText text={description} /></span>
        </div>
      )}
      {data.data && items.length === 0 && <EmptyState>{t('No comments')}</EmptyState>}
      {items.length > 0 && <div className={styles.heading}><MessageSquare size={16} /> {t('Comments')}</div>}
      {items.map(c => (
        <div key={c.id} className={styles.comment}>
          <Cover src={c.avatar} size={36} round />
          <div className={styles.body}>
            <div className={styles.meta}><span className={styles.author}>{c.author}</span> {c.published}</div>
            <div className={styles.text}><RichText text={c.text} /></div>
            <div className={styles.stats}>
              {c.likes && <span><ThumbsUp size={13} /> {c.likes}</span>}
              {/* replyCount бывает «1.2K»: Number() даёт NaN, и t() берёт форму «много» */}
              {c.replies && c.replies !== '0' && <span>{t('{count} replies', { count: c.replies, n: Number(c.replies) })}</span>}
            </div>
          </div>
        </div>
      ))}
      {hasMore && <LoadMore onVisible={loadMore} busy={busy} failed={failed} />}
    </div>
  )
}
