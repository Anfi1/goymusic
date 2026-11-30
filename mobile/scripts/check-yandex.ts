// node scripts/check-yandex.ts — самопроверка md5, подписи ссылки Яндекса, разбора трека и выбора варианта, без сети
import assert from 'node:assert'
import { createHash } from 'node:crypto'
import { mixRadio, pickMatch } from '../src/api/matching.ts'
import { md5 } from '../src/api/md5.ts'
import { albumItem, pagesOf, playlistCover, playlistId, shelf, trackIds, trackItem } from '../src/api/yandexItems.ts'
import { endType, fromOfStation, knownLoudness, pickVariant, signLink, stationOfSource, stationSource, toYandexTrack } from '../src/api/yandexTrack.ts'

assert.equal(md5(''), 'd41d8cd98f00b204e9800998ecf8427e')
assert.equal(md5('abc'), '900150983cd24fb0d6963f7d28e17f72')
for (const s of ['a'.repeat(55), 'a'.repeat(56), 'a'.repeat(64), 'длинная строка длиннее шестидесяти четырёх байт в UTF-8: привет, мир! 🎵', 'x'.repeat(1000)]) {
  assert.equal(md5(s), createHash('md5').update(s).digest('hex'), s.slice(0, 20))
}

// подпись: тот же md5 от соли, пути без ведущего слэша и s
const link = { host: 's1.storage.yandex.net', path: '/rmusic/x/y.mp3', ts: '1a2b3c', s: 'deadbeef' }
const sign = createHash('md5').update('XGRlBW9FXlekgbPrRHuSiA' + 'rmusic/x/y.mp3' + 'deadbeef').digest('hex')
assert.equal(signLink(link), `https://s1.storage.yandex.net/get-mp3/${sign}/1a2b3c/rmusic/x/y.mp3`)

// образец ответа POST /tracks (поля и формат как в живом, без аккаунта)
const sample = {
  id: '10994777', title: 'Sapphire', version: 'Remix', durationMs: 251440, r128: { i: -14.23, tp: -0.89 },
  artists: [{ id: 114381, name: 'Andy Hunter' }, { id: 5, name: 'Guest' }],
  albums: [{ id: 1193829, title: 'Colour', coverUri: 'avatars.yandex.net/get-music-content/16334817/daef4251.a.1193829-5/%%' }],
  coverUri: '', ogImage: '',
}
const track = toYandexTrack(sample)
assert.equal(track.videoId, 'ym:10994777')
assert.equal(track.title, 'Sapphire (Remix)')
assert.equal(track.artist, 'Andy Hunter, Guest')
assert.deepEqual(track.artists, [{ name: 'Andy Hunter', id: 'ym:114381' }, { name: 'Guest', id: 'ym:5' }])
assert.equal(track.artistId, 'ym:114381')
assert.equal(track.albumId, 'ym:1193829')
assert.equal(track.album, 'Colour')
assert.equal(track.duration, 251)
assert.equal(track.thumbnail, 'https://avatars.yandex.net/get-music-content/16334817/daef4251.a.1193829-5/400x400', 'обложка трека пуста: берём альбом')
assert.ok(Math.abs(knownLoudness('10994777')! - (-14.23 + 7)) < 1e-9)
assert.equal(knownLoudness('1'), undefined)
assert.equal(toYandexTrack({ id: 2, title: 'T', coverUri: 'h/%%' }).thumbnail, 'https://h/400x400')

const v = (codec: string, bitrateInKbps: number) => ({ codec, bitrateInKbps, downloadInfoUrl: `${codec}${bitrateInKbps}` })
const infos = [v('aac', 192), v('mp3', 128), v('mp3', 192), v('mp3', 320)]
assert.equal(pickVariant(infos, 'high').downloadInfoUrl, 'mp3320')
assert.equal(pickVariant(infos, 'low').downloadInfoUrl, 'mp3128')
assert.equal(pickVariant([v('aac', 64), v('aac', 192)], 'high').downloadInfoUrl, 'aac192', 'без mp3 берём что есть')
assert.equal(pickVariant([v('mp3', 192)], 'low').downloadInfoUrl, 'mp3192', 'один вариант играет и на low')
// --- yandexItems: образцы в форме живых ответов
const album = { id: 44142111, title: 'ЧАПСТИКС', year: 2026, coverUri: 'avatars.yandex.net/get-music-content/20305588/abb5c5f1.a.44142111-1/%%', artists: [{ id: 4622993, name: 'BOOKER' }, { id: 7, name: 'Guest' }] }
assert.deepEqual(albumItem(album), {
  kind: 'album', id: 'ym:44142111', title: 'ЧАПСТИКС', subtitle: 'BOOKER, Guest, 2026',
  thumbnail: 'https://avatars.yandex.net/get-music-content/20305588/abb5c5f1.a.44142111-1/400x400',
})
assert.equal(albumItem({ id: 1, title: 'X', ogImage: 'h/%%' }).subtitle, '', 'без артистов и года подзаголовок пуст')

const song = trackItem(sample)
assert.equal(song.kind, 'song')
assert.equal(song.id, 'ym:10994777')
assert.equal(song.track?.title, 'Sapphire (Remix)')
assert.equal(song.subtitle, 'Andy Hunter, Guest')

// обложка плейлиста: своя, потом мозаика (первый трек), потом ogImage; у личных плейлистов uri с версией после %%
const pl = { uid: 103372440, kind: 2742, cover: { type: 'pic', uri: 'avatars.yandex.net/get-music-user-playlist/38/x/%%?1753372787156' } }
assert.equal(playlistId(pl), 'ym:103372440:2742')
assert.equal(playlistCover(pl), 'https://avatars.yandex.net/get-music-user-playlist/38/x/400x400?1753372787156')
assert.equal(playlistCover({ cover: { type: 'mosaic', itemsUri: ['a/%%', 'b/%%'] }, ogImage: 'z/%%' }), 'https://a/400x400')
assert.equal(playlistCover({ ogImage: 'z/%%' }), 'https://z/400x400')
assert.equal(playlistCover({}), '')

assert.deepEqual(shelf('Empty', []), [], 'пустая полка не создаётся')
assert.equal(shelf('Chart', [song], 'rows', { browseId: 'ym:chart', title: 'Charts' })[0].more?.browseId, 'ym:chart')
assert.equal(trackIds([{ id: 1, albumId: 2 }, { id: '3' }, { id: 4, albumId: 5 }]), '1:2,3,4:5')

// страницы: 7 id по 3 дают 3+3+1, на последней next нет, куски не пересекаются
const loaded: number[][] = []
let page = await pagesOf([1, 2, 3, 4, 5, 6, 7], async c => { loaded.push(c); return c.map(x => x * 10) }, 3)
const all = [...page.items]
while (page.next) { page = await page.next(); all.push(...page.items) }
assert.deepEqual(loaded, [[1, 2, 3], [4, 5, 6], [7]])
assert.deepEqual(all, [10, 20, 30, 40, 50, 60, 70])
assert.equal((await pagesOf([1, 2, 3], async c => c, 3)).next, undefined, 'ровно одна страница: next нет')
assert.deepEqual(await pagesOf([], async c => c, 3), { items: [], next: undefined })
// конец прослушивания: до конца меньше 3 с это trackFinished, иначе причина смены трека
assert.equal(endType(248, 251, 'skip'), 'trackFinished')
assert.equal(endType(250, 251, 'skip'), 'trackFinished')
assert.equal(endType(40, 251, 'skip'), 'skip')
assert.equal(endType(5, 0, 'skip'), 'skip', 'длительность неизвестна: не считаем доигранным')
assert.equal(endType(251, 251, 'trackFinished'), 'trackFinished')
// станция живёт в source очереди
assert.equal(stationOfSource(stationSource('user:onyourwave')), 'user:onyourwave')
assert.equal(stationOfSource('wave'), null)
assert.equal(stationOfSource(null), null)
assert.equal(fromOfStation('genre:rock'), 'genre-rock')

// смешанное радио: выбор совпадения затравки и чередование без дублей
const tr = (videoId: string, title: string, artist: string, duration = 200) => ({ videoId, title, artist, duration, thumbnail: '' })
const seed = tr('yt1', 'Bohemian Rhapsody', 'Queen', 355)
assert.equal(pickMatch(seed, [tr('ym:1', 'Bohemian Rhapsody (Live)', 'Queen', 300), tr('ym:2', 'Bohemian Rhapsody (Remastered 2011)', 'Queen', 356)])?.videoId, 'ym:2')
assert.equal(pickMatch(seed, [tr('ym:3', 'Bohemian Rhapsody', 'Some Cover Band'), tr('ym:4', 'Another One Bites the Dust', 'Queen')]), null)
assert.equal(pickMatch(tr('yt2', 'Группа крови', 'Кино'), [tr('ym:5', 'Gruppa krovi', 'Kino')])?.videoId, 'ym:5')
const queue = [tr('yt1', 'A', 'X')]
// A уже в очереди, C из Яндекса дублирует C из YouTube: остальное чередуется
const mixed = mixRadio(
  [[tr('yt2', 'B', 'X'), tr('yt3', 'C (Remastered)', 'Y'), tr('yt4', 'D', 'Z')], [tr('ym:1', 'A', 'X'), tr('ym:2', 'E', 'W'), tr('ym:3', 'c', 'y'), tr('ym:4', 'F', 'V')]],
  queue,
)
assert.deepEqual(mixed.map(t => t.videoId), ['yt2', 'yt3', 'ym:2', 'yt4', 'ym:4'])

console.log('yandex ok')
