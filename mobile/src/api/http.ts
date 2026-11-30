import { CapacitorHttp } from '@capacitor/core'
import { t } from '../i18n'

// fetch через нативный HTTP: WebView режет запросы к youtube.com по CORS.
// ponytail: тело запроса читается как текст, бинарные POST сломаются (youtubei.js шлёт JSON).
export async function nativeFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  const req = new Request(input, init)
  const headers: Record<string, string> = {}
  // не req.headers: Request молча выкидывает Cookie/Origin, а они нужны для авторизации
  new Headers(init?.headers ?? req.headers).forEach((v, k) => { headers[k] = v })
  // куки подставляет нативный CookieHandler Capacitor из CookieManager WebView, второй заголовок не нужен
  delete headers.cookie
  const body = req.method === 'GET' || req.method === 'HEAD' ? undefined
    : typeof init?.body === 'string' ? init.body : await req.text()

  return withRetry(req, headers, body)
}

// Без таймаута главная и поиск висят на спиннере вечно: сеть молча упала, ответа не будет.
// Повторяем только то, что со второго раза может пройти (429, 5xx, оборванное соединение), и только там, где повтор ничего не создаёт
const RETRIES = 2
const TIMEOUT = 20000
const BACKOFF = 500
// CapacitorHttp отдаёт сетевые сбои словами: обрыв по DNS повторять бессмысленно, адрес сам не появится, только отказ отложим
const OFFLINE = /unable to resolve host|unknown host|network is unreachable|failed to connect|connection refused|econnrefused/i
// остальные вызовы youtubei.js повторяются без последствий, а создание плейлиста на повторе завело бы второй плейлист
const NO_RETRY = /\/playlist\/create\b/
const wait = (ms: number) => new Promise(r => setTimeout(r, ms))

async function withRetry(req: Request, headers: Record<string, string>, body?: string): Promise<Response> {
  for (let attempt = 0; ; attempt++) {
    let timer: ReturnType<typeof setTimeout> | undefined
    const giveUp = attempt >= RETRIES || NO_RETRY.test(req.url)
    try {
      const pending = CapacitorHttp.request({ url: req.url, method: req.method, headers, data: body, responseType: 'text' })
      // нативный запрос Promise.race не отменяет, а его поздний отказ уже никому не нужен: без catch он станет unhandled rejection
      pending.catch(() => {})
      const res: any = await Promise.race([
        pending,
        new Promise((_, no) => { timer = setTimeout(() => no(new Error(t('Request timed out after {ms}ms', { ms: TIMEOUT }))), TIMEOUT) }),
      ])
      if (!giveUp && isWorthRetry(res.status)) { await wait(BACKOFF * 2 ** attempt); continue }
      return build(req, res)
    } catch (e: any) {
      // оборванное соединение и таймаут со второго раза могут пройти, обрыв по DNS — нет
      if (giveUp || OFFLINE.test(String(e?.message ?? e))) throw e
      await wait(BACKOFF * 2 ** attempt)
    } finally {
      clearTimeout(timer)
    }
  }
}

// YouTube отдаёт 429 и 5xx, когда не справился: тот же запрос с другого раза проходит
const isWorthRetry = (status: number) => status === 429 || (status >= 500 && status < 600)

function build(req: Request, res: { status: number; data: any; headers: any; url?: string }): Response {
  const text = typeof res.data === 'string' ? res.data : JSON.stringify(res.data)
  const nullBody = res.status === 204 || res.status === 304
  const out = new Response(nullBody ? null : text, { status: res.status, headers: res.headers })
  Object.defineProperty(out, 'url', { value: res.url || req.url })
  return out
}
