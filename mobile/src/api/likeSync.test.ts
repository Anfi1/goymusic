import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { createStreamLikeTracker, loadStoredLikedIds, mergeLikedPage, resolveTrackLiked, saveStoredLikedIds } from './likeSync.ts'

describe('createStreamLikeTracker', () => {
  it('patches cached stream so switching back and forth keeps the like', () => {
    const tracker = createStreamLikeTracker()
    const cachedStream = { url: 'https://example.test/a', liked: false as boolean | null }

    tracker.recordMutation('trackA', true)
    tracker.patchResolvedStream(cachedStream, true)

    assert.equal(cachedStream.liked, true)
    const ver = tracker.versionOf('trackA')
    assert.deepEqual(tracker.resolveIncomingLike('trackA', ver, cachedStream.liked), { liked: true, stale: false })
  })

  it('ignores stale in-flight stream liked=false when user liked the track mid-request', () => {
    const tracker = createStreamLikeTracker()
    const startedVer = tracker.versionOf('trackA')

    // Пользователь поставил лайк, пока streamOf/getTracking был в полете
    tracker.recordMutation('trackA', true)

    const resolved = tracker.resolveIncomingLike('trackA', startedVer, false)
    assert.deepEqual(resolved, { liked: true, stale: true })
  })

  it('accepts fresh server liked when no local mutation happened during request', () => {
    const tracker = createStreamLikeTracker()
    const startedVer = tracker.versionOf('labyrinth')

    const resolved = tracker.resolveIncomingLike('labyrinth', startedVer, true)
    assert.deepEqual(resolved, { liked: true, stale: false })
  })

  it('ignores stale subsequent /next INDIFFERENT within sticky window after local like', () => {
    let clock = 10_000
    const tracker = createStreamLikeTracker(() => clock, 60_000)

    tracker.recordMutation('trackA', true)
    // Запрос /next стартовал уже после клика (версия совпадает), но YouTube еще отдает старый INDIFFERENT
    const startedVer = tracker.versionOf('trackA')
    clock += 5_000

    assert.deepEqual(tracker.resolveIncomingLike('trackA', startedVer, false), { liked: true, stale: true })
    // Как только сервер догнал, ответ принимается как свежий
    assert.deepEqual(tracker.resolveIncomingLike('trackA', startedVer, true), { liked: true, stale: false })
    // После истечения окна защиты серверному ответу снова можно верить
    clock += 65_000
    assert.deepEqual(tracker.resolveIncomingLike('trackA', startedVer, false), { liked: false, stale: false })
  })

  it('rolls back cleanly if like request fails and user did not toggle again', () => {
    const tracker = createStreamLikeTracker()
    const cachedStream = { liked: false as boolean | null }

    tracker.recordMutation('trackA', true)
    tracker.patchResolvedStream(cachedStream, true)
    // Имитация ошибки сети: откат обратно к false
    tracker.recordMutation('trackA', false)
    tracker.patchResolvedStream(cachedStream, false)

    assert.equal(cachedStream.liked, false)
  })
})

describe('mergeLikedPage', () => {
  it('accumulates multi-page VLLM results and preserves mid-fetch unlike mutations', () => {
    const mutations = new Map<string, boolean>([
      ['unlikedMidFetch', false],
      ['likedMidFetch', true],
    ])
    const allFetched = new Set(['recent1', 'unlikedMidFetch'])
    const afterPage1 = mergeLikedPage(new Set(['staleOld']), ['recent1', 'unlikedMidFetch'], mutations, false)

    assert.equal(afterPage1.has('recent1'), true)
    assert.equal(afterPage1.has('staleOld'), true)
    assert.equal(afterPage1.has('likedMidFetch'), true)
    assert.equal(afterPage1.has('unlikedMidFetch'), false)

    allFetched.add('faceLabyrinth')
    const afterFinalPage = mergeLikedPage(afterPage1, ['faceLabyrinth'], mutations, true, allFetched)

    assert.equal(afterFinalPage.has('faceLabyrinth'), true)
    assert.equal(afterFinalPage.has('likedMidFetch'), true)
    assert.equal(afterFinalPage.has('unlikedMidFetch'), false)
    // После полной пагинации устаревший id из localStorage очищается
    assert.equal(afterFinalPage.has('staleOld'), false)
  })

  it('keeps cached IDs when pagination stops early (complete = false)', () => {
    const next = mergeLikedPage(new Set(['cachedOlderLike']), ['recent1'], new Map(), false)
    assert.equal(next.has('cachedOlderLike'), true)
    assert.equal(next.has('recent1'), true)
  })

  it('preserves observed YT likes across complete VLLM sync unless explicitly unliked', () => {
    const observed = new Set(['ytAlbumLike', 'unlikedByUser'])
    const mutations = new Map<string, boolean>([['unlikedByUser', false]])
    const allFetched = new Set(['vllmTrack'])
    const next = mergeLikedPage(new Set(['staleOld']), ['vllmTrack'], mutations, true, allFetched, observed)

    assert.equal(next.has('vllmTrack'), true)
    assert.equal(next.has('ytAlbumLike'), true)
    assert.equal(next.has('unlikedByUser'), false)
    assert.equal(next.has('staleOld'), false)
  })

  it('does not wipe non-empty cache when VLLM returns an empty response', () => {
    const next = mergeLikedPage(new Set(['existing1', 'existing2']), [], new Map(), true, new Set())
    assert.equal(next.has('existing1'), true)
    assert.equal(next.has('existing2'), true)
  })
})

describe('resolveTrackLiked', () => {
  it('trusts YouTube track.liked when not synced yet, but local unlike always overrides', () => {
    const emptySet = new Set<string>()
    assert.equal(resolveTrackLiked({ videoId: 'a', liked: true }, emptySet), true)
    assert.equal(resolveTrackLiked({ videoId: 'a', liked: false }, emptySet), false)
    assert.equal(resolveTrackLiked({ videoId: 'a', liked: true }, emptySet, new Map([['a', false]])), false)
  })

  it('matches counterpart likeTargetId in synced/observed set and local mutations', () => {
    assert.equal(
      resolveTrackLiked({ videoId: 'omv1', likeTargetId: 'atv1' }, new Set(['atv1'])),
      true,
    )
    assert.equal(
      resolveTrackLiked({ videoId: 'omv1', likeTargetId: 'atv1', liked: true }, new Set(['atv1']), new Map([['atv1', false]])),
      false,
    )
  })
})

describe('stored liked IDs', () => {
  it('round-trips non-empty string IDs through storage', () => {
    const data = new Map<string, string>()
    const storage = {
      getItem: (k: string) => data.get(k) ?? null,
      setItem: (k: string, v: string) => { data.set(k, v) },
      removeItem: (k: string) => { data.delete(k) },
    }
    saveStoredLikedIds(storage, 'gm_yt_liked_ids', new Set(['a', 'b']))
    const loaded = loadStoredLikedIds(storage, 'gm_yt_liked_ids')
    assert.deepEqual([...loaded].sort(), ['a', 'b'])

    saveStoredLikedIds(storage, 'gm_yt_liked_ids', new Set())
    assert.equal(data.has('gm_yt_liked_ids'), false)
  })
})
