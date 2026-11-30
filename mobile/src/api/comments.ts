import { getYT } from './yt'
import type { Page } from '../types'

export interface Comment {
  id: string
  author: string
  avatar: string
  text: string
  published: string
  likes: string
  replies: string
}

export interface CommentsData {
  description: string
  comments: Page<Comment>
}

// youtubei.js 17 не разбирает новый формат комментариев (commentViewModel + entity mutations),
// поэтому /next читаем сырым.
const next = async (payload: object) => (await (await getYT()).actions.execute('/next', { ...payload, client: 'WEB', parse: false })).data as any

function findToken(node: any): string | undefined {
  return node?.continuationItemRenderer?.continuationEndpoint?.continuationCommand?.token
}

async function loadPage(token: string): Promise<Page<Comment>> {
  const d = await next({ continuation: token })
  const items: any[] = (d.onResponseReceivedEndpoints ?? [])
    .flatMap((e: any) => (e.reloadContinuationItemsCommand ?? e.appendContinuationItemsAction)?.continuationItems ?? [])
  const entities = new Map<string, any>()
  for (const m of d.frameworkUpdates?.entityBatchUpdate?.mutations ?? []) {
    if (m.payload?.commentEntityPayload) entities.set(m.entityKey, m.payload.commentEntityPayload)
  }
  const comments = items.flatMap(it => {
    const key = it.commentThreadRenderer?.commentViewModel?.commentViewModel?.commentKey
    const c = key && entities.get(key)
    if (!c) return []
    return [{
      id: c.properties?.commentId ?? key,
      author: c.author?.displayName ?? '',
      avatar: c.author?.avatarThumbnailUrl ?? '',
      text: c.properties?.content?.content ?? '',
      published: c.properties?.publishedTime ?? '',
      likes: c.toolbar?.likeCountNotliked ?? '',
      replies: c.toolbar?.replyCount ?? '',
    }]
  })
  const more = findToken(items.at(-1))
  return { items: comments, next: more ? () => loadPage(more) : undefined }
}

export async function getComments(videoId: string): Promise<CommentsData> {
  const d = await next({ videoId })
  const contents: any[] = d.contents?.twoColumnWatchNextResults?.results?.results?.contents ?? []
  const section = contents.find(c => c.itemSectionRenderer?.sectionIdentifier === 'comment-item-section')?.itemSectionRenderer
  const description: string = contents.find(c => c.videoSecondaryInfoRenderer)?.videoSecondaryInfoRenderer?.attributedDescription?.content ?? ''
  const token = findToken(section?.contents?.[0])
  return {
    description,
    comments: token ? await loadPage(token) : { items: [] },
  }
}

/** Разбивает текст на куски, таймкоды (1:23, 1:02:03) становятся числами секунд */
export function splitTimestamps(text: string): (string | { label: string; seconds: number })[] {
  const out: (string | { label: string; seconds: number })[] = []
  let last = 0
  for (const m of text.matchAll(/\b(?:(\d{1,2}):)?(\d{1,2}):(\d{2})\b/g)) {
    const [label, h, mm, ss] = m
    out.push(text.slice(last, m.index))
    out.push({ label, seconds: (+(h ?? 0)) * 3600 + +mm * 60 + +ss })
    last = m.index! + label.length
  }
  out.push(text.slice(last))
  return out.filter(p => p !== '')
}

if (import.meta.env.DEV) {
  const p = splitTimestamps('drop at 1:23 and 1:02:03!')
  console.assert(p.length === 5 && (p[1] as any).seconds === 83 && (p[3] as any).seconds === 3723, 'splitTimestamps')
}
