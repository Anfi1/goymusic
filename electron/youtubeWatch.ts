import { createHash } from 'node:crypto'
import { existsSync, unlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import type { Cookies } from 'electron'

export async function refreshWatchScope(root: string, cookies: () => Cookies) {
  const file = join(root, 'youtube-watch-scope.json')
  try {
    if (existsSync(file)) unlinkSync(file)
    if (!existsSync(join(root, 'browser.json'))) return
    const entries = await cookies().get({ url: 'https://www.youtube.com/watch' })
    // В файл попадают только отпечатки разрешенных Chromium пар из общей области YouTube.
    const scope = Object.create(null) as Record<string, number>
    for (const cookie of entries) {
      if (cookie.hostOnly || cookie.domain !== '.youtube.com' || cookie.name.startsWith('__Host-')) continue
      const hash = createHash('sha256').update(cookie.name + '=' + cookie.value).digest('hex')
      scope[hash] = cookie.expirationDate ?? 0
    }
    writeFileSync(file, JSON.stringify(scope), { mode: 0o600 })
  } catch {
    // Без списка разрешений Python не передает данные входа другому хосту.
  }
}
