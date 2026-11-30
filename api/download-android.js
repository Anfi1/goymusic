let cached = null; // { url, ts }
const TTL = 10 * 60 * 1000;
const FALLBACK_URL = 'https://github.com/Anfi1/goymusic/releases';

function _resetCache() {
  cached = null;
}

async function handler(req, res) {
  if (cached && Date.now() - cached.ts < TTL) {
    res.setHeader('Location', cached.url);
    return res.status(302).end();
  }

  try {
    const r = await fetch('https://api.github.com/repos/Anfi1/goymusic/releases?per_page=30', {
      headers: {
        'User-Agent': 'Mozilla/5.0 (compatible; GoyMusic/1.0)',
        Accept: 'application/vnd.github+json',
      },
    });
    if (!r.ok) throw new Error(`GitHub API ${r.status}`);
    const releases = await r.json();

    let apkAsset = null;
    for (const release of Array.isArray(releases) ? releases : []) {
      if (!release || release.draft) continue;
      if (typeof release.tag_name !== 'string' || !release.tag_name.startsWith('android-v')) continue;
      const asset = (release.assets || []).find(
        (a) => a && typeof a.name === 'string' && a.name.endsWith('.apk') && a.browser_download_url,
      );
      if (asset) {
        apkAsset = asset;
        break;
      }
    }

    if (!apkAsset) throw new Error('No .apk asset in android-v* releases');

    cached = { url: apkAsset.browser_download_url, ts: Date.now() };
    res.setHeader('Location', apkAsset.browser_download_url);
    res.status(302).end();
  } catch (e) {
    res.setHeader('Location', FALLBACK_URL);
    res.status(302).end();
  }
}

module.exports = handler;
module.exports._resetCache = _resetCache;
