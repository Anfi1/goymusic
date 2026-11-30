let cached = null; // { url, ts }
const TTL = 10 * 60 * 1000;
const FALLBACK_URL = 'https://github.com/Anfi1/goymusic/releases';
const RELEASES_BASE_URL = 'https://api.github.com/repos/Anfi1/goymusic/releases';

function _resetCache() {
  cached = null;
}

function parseAndroidSemver(tagName) {
  if (typeof tagName !== 'string' || !tagName.startsWith('android-v')) return null;
  const m = /^(\d+)\.(\d+)\.(\d+)$/.exec(tagName.slice('android-v'.length));
  if (!m) return null;
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

function compareSemverTuple(a, b) {
  return a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
}

function pickBestAndroidApk(releases) {
  let best = null;
  for (const release of Array.isArray(releases) ? releases : []) {
    if (!release || release.draft) continue;
    const ver = parseAndroidSemver(release.tag_name);
    if (!ver) continue;
    const asset = (release.assets || []).find(
      (a) => a && typeof a.name === 'string' && a.name.endsWith('.apk') && a.browser_download_url,
    );
    if (!asset) continue;
    if (!best || compareSemverTuple(ver, best.ver) > 0) {
      best = { ver, url: asset.browser_download_url };
    }
  }
  return best;
}

async function fetchReleasesPage(page) {
  const r = await fetch(`${RELEASES_BASE_URL}?per_page=100&page=${page}`, {
    headers: {
      'User-Agent': 'Mozilla/5.0 (compatible; GoyMusic/1.0)',
      Accept: 'application/vnd.github+json',
    },
  });
  if (!r.ok) throw new Error(`GitHub API ${r.status}`);
  const data = await r.json();
  return Array.isArray(data) ? data : [];
}

async function handler(req, res) {
  if (cached && Date.now() - cached.ts < TTL) {
    res.setHeader('Location', cached.url);
    return res.status(302).end();
  }

  try {
    const page1 = await fetchReleasesPage(1);
    let best = pickBestAndroidApk(page1);
    if (!best && page1.length === 100) {
      const page2 = await fetchReleasesPage(2);
      best = pickBestAndroidApk(page2);
    }

    if (!best) throw new Error('No .apk asset in android-v* releases');

    cached = { url: best.url, ts: Date.now() };
    res.setHeader('Location', best.url);
    res.status(302).end();
  } catch (e) {
    res.setHeader('Location', FALLBACK_URL);
    res.status(302).end();
  }
}

module.exports = handler;
module.exports._resetCache = _resetCache;
