import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { compareSemver, fetchLatestAndroidRelease, pickLatestAndroidRelease, type GitHubRelease } from './updater.ts'

describe('compareSemver', () => {
  it('compares major, minor and patch numbers', () => {
    assert.equal(compareSemver('0.1.1', '0.1.0'), 1)
    assert.equal(compareSemver('0.2.0', '0.1.9'), 1)
    assert.equal(compareSemver('1.0.0', '0.9.9'), 1)
    assert.equal(compareSemver('0.1.0', '0.1.1'), -1)
    assert.equal(compareSemver('0.1.9', '0.2.0'), -1)
    assert.equal(compareSemver('1.2.3', '1.2.3'), 0)
  })

  it('strips android-v and v prefixes', () => {
    assert.equal(compareSemver('android-v0.2.0', 'v0.1.9'), 1)
    assert.equal(compareSemver('android-v1.0.0', '1.0.0'), 0)
    assert.equal(compareSemver('v0.1.0', 'android-v0.1.1'), -1)
  })
})

describe('pickLatestAndroidRelease', () => {
  it('picks latest non-draft android-v* release with an apk asset and ignores desktop/empty releases', () => {
    const releases: GitHubRelease[] = [
      {
        tag_name: 'v7.1.31',
        draft: false,
        prerelease: false,
        body: 'Desktop release',
        assets: [{ name: 'GoyMusic-Setup-7.1.31.exe', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/v7.1.31/GoyMusic-Setup-7.1.31.exe' }],
      },
      {
        tag_name: 'android-v0.3.0',
        draft: true,
        prerelease: true,
        body: 'Draft release',
        assets: [{ name: 'GoyMusic-Android-0.3.0.apk', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/android-v0.3.0/GoyMusic-Android-0.3.0.apk' }],
      },
      {
        tag_name: 'android-v0.2.5',
        draft: false,
        prerelease: true,
        body: 'Missing APK asset',
        assets: [{ name: 'notes.txt', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/android-v0.2.5/notes.txt' }],
      },
      {
        tag_name: 'android-v0.1.2',
        draft: false,
        prerelease: true,
        body: 'Older android release',
        assets: [{ name: 'GoyMusic-Android-0.1.2.apk', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/android-v0.1.2/GoyMusic-Android-0.1.2.apk' }],
      },
      {
        tag_name: 'android-v0.2.0',
        draft: false,
        prerelease: true,
        body: 'Latest valid android release',
        assets: [{ name: 'GoyMusic-Android-0.2.0.apk', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/android-v0.2.0/GoyMusic-Android-0.2.0.apk' }],
      },
    ]

    const picked = pickLatestAndroidRelease(releases, '0.1.0')
    assert.deepEqual(picked, {
      version: '0.2.0',
      tagName: 'android-v0.2.0',
      apkUrl: 'https://github.com/Anfi1/goymusic/releases/download/android-v0.2.0/GoyMusic-Android-0.2.0.apk',
      fileName: 'GoyMusic-Android-0.2.0.apk',
      notes: 'Latest valid android release',
    })
  })

  it('returns null for empty list, only desktop releases, or when up to date', () => {
    assert.equal(pickLatestAndroidRelease([], '0.1.0'), null)
    assert.equal(
      pickLatestAndroidRelease(
        [
          {
            tag_name: 'v7.2.0',
            draft: false,
            prerelease: false,
            assets: [{ name: 'GoyMusic-Setup-7.2.0.exe', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/v7.2.0/GoyMusic-Setup-7.2.0.exe' }],
          },
        ],
        '0.1.0',
      ),
      null,
    )
    assert.equal(
      pickLatestAndroidRelease(
        [
          {
            tag_name: 'android-v0.1.0',
            draft: false,
            prerelease: true,
            assets: [{ name: 'GoyMusic-Android-0.1.0.apk', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/android-v0.1.0/GoyMusic-Android-0.1.0.apk' }],
          },
        ],
        '0.1.0',
      ),
      null,
    )
    assert.equal(
      pickLatestAndroidRelease(
        [
          {
            tag_name: 'android-v0.1.0',
            draft: false,
            prerelease: true,
            assets: [{ name: 'GoyMusic-Android-0.1.0.apk', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/android-v0.1.0/GoyMusic-Android-0.1.0.apk' }],
          },
        ],
        '0.2.0',
      ),
      null,
    )
  })
})

describe('fetchLatestAndroidRelease', () => {
  it('requests per_page=100 and falls back to page=2 when page 1 has 100 non-android releases', async () => {
    const calls: string[] = []
    const desktopRelease = (i: number): GitHubRelease => ({
      tag_name: `v7.1.${i}`,
      draft: false,
      prerelease: false,
      assets: [{ name: `GoyMusic-Setup-7.1.${i}.exe`, browser_download_url: `https://github.com/Anfi1/goymusic/releases/download/v7.1.${i}/setup.exe` }],
    })
    const page1 = Array.from({ length: 100 }, (_, i) => desktopRelease(i))
    const page2: GitHubRelease[] = [
      {
        tag_name: 'android-v0.2.0',
        draft: false,
        prerelease: true,
        body: 'From page 2',
        assets: [{ name: 'GoyMusic-Android-0.2.0.apk', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/android-v0.2.0/GoyMusic-Android-0.2.0.apk' }],
      },
    ]

    const mockFetch = (async (url: string | URL | Request) => {
      const s = String(url)
      calls.push(s)
      const body = s.includes('page=2') ? page2 : page1
      return new Response(JSON.stringify(body), { status: 200, headers: { 'Content-Type': 'application/json' } })
    }) as typeof fetch

    const picked = await fetchLatestAndroidRelease('0.1.0', mockFetch)
    assert.deepEqual(calls, [
      'https://api.github.com/repos/Anfi1/goymusic/releases?per_page=100',
      'https://api.github.com/repos/Anfi1/goymusic/releases?page=2&per_page=100',
    ])
    assert.equal(picked?.version, '0.2.0')
    assert.equal(picked?.notes, 'From page 2')
  })

  it('does not fetch page=2 when page 1 has fewer than 100 releases or already has an android release', async () => {
    const calls: string[] = []
    const mockFetch = (async (url: string | URL | Request) => {
      calls.push(String(url))
      return new Response(
        JSON.stringify([
          {
            tag_name: 'android-v0.1.0',
            draft: false,
            prerelease: true,
            assets: [{ name: 'GoyMusic-Android-0.1.0.apk', browser_download_url: 'https://github.com/Anfi1/goymusic/releases/download/android-v0.1.0/GoyMusic-Android-0.1.0.apk' }],
          },
        ]),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      )
    }) as typeof fetch

    const picked = await fetchLatestAndroidRelease('0.1.0', mockFetch)
    assert.equal(picked, null)
    assert.deepEqual(calls, ['https://api.github.com/repos/Anfi1/goymusic/releases?per_page=100'])
  })
})
