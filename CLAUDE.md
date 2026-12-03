# GoyMusic — гид по проекту

Десктоп-плеер (Electron) поверх YouTube Music с собственным аудио-движком.
Источник данных — Python-бэкенд (`ytmusicapi` + `pytubefix`/`yt-dlp`), UI — React/TS.

## Стек

- **Electron main**: `electron/main.ts`, preload `electron/preload.ts` → `dist-electron/`
- **Renderer**: React + TypeScript + Vite, TanStack Query, React Virtuoso → `src/`, `index.html`
- **Backend**: Python `python/api.py` (один процесс, протокол stdin/stdout JSON-строками)
- **Сборка**: `tsc && vite build`, упаковка `electron-builder` (NSIS, Windows)

> Миграция бэкенда на `youtubei.js` **архивирована** (ветка `archive`) — в `main` стек остаётся на Python. Не трогать без явной просьбы.

## Команды

```bash
npm run dev      # Vite dev (renderer)
npm run build    # tsc + vite build
npm run pack     # build + electron-builder --dir (без инсталлятора)
npm run dist     # build + установщик
```

Python: зависимости в `requirements.txt`, venv в `venv/`. Electron при старте ищет интерпретатор: bundled `python/bin/python.exe` → `venv` → системный `python3` (`electron/main.ts`), **в dev тоже**: bundled в исключениях VPN, а `venv` запускает системный Python через VPN, и ссылки googlevideo (привязаны к IP резолвера) дают renderer'у 403. Пакеты в bundled: `python\bin\python.exe -m pip install -r python\requirements.txt`. Тестовые скрипты гонять им же.

## Архитектура и поток данных

```
React (src/) ──window.bridge.pyCall──▶ preload ──ipc 'py:call'──▶ main.ts
   ▲                                                                  │ spawn + stdin
   └────────── ipc 'py:event' / ответ ◀── pendingCalls ◀── stdout ◀── python/api.py
```

- Renderer вызывает Python: `window.bridge.pyCall('<command>', args)`; диспетчер команд — `handle_request` в `python/api.py` (≈стр. 1690+, ~60 команд).
- Аудио играет **HTML5 `<audio>`** с двойной буферизацией и Web Audio (нормализация, 6-полосный EQ): `src/api/player.ts`. Поток — stream URL от `get_stream_url` (быстрый путь: авторизованный WEB_REMIX player через ytmusicapi, подпись и параметр `n` решателем yt-dlp-ejs в прогретом node (`_ejs_solve`: свои у pytubefix ломаются на новых плеерах), ~0.3с, opus 251, botGuard-токен под video_id; без кук анонимный WEB_MUSIC с botGuard-токеном; путь, словивший бот-чек `LOGIN_REQUIRED`, пропускается 15 мин → гонка клиентов yt-dlp).
- Инварианты быстрого старта YT-потока и сети на ПК:
  - `youtube.com` отдает ~18 KB заголовков (`connection-allowlist-report-only`), что превышает дефолт Node/undici 16 KB (`UND_ERR_HEADERS_OVERFLOW`) и ломает воркеры BotGuard/EJS: обязательно сохранять `--max-http-header-size=131072` в `python/api.py` (`_bg_mint`, `NODE_OPTIONS`) и `electron/main.ts` (`NODE_OPTIONS`).
  - A/B-ветка `player_ias_tcl.vflset` ломает `_ejs_solve`: нормализовать URL плеера к `player_embed.vflset/en_US/base.js`.
  - Десктопный `<audio>` ставит `crossOrigin="anonymous"`, поэтому прогрев соединения при префетче (`warmStreamConnection`, `&range=0-0` в `src/api/stream.ts`) обязан использовать `mode: 'cors', credentials: 'omit'`, чтобы делить uncredentialed сокет-пул Chromium (в отличие от мобильного `credentials: 'include'`).
  - Системный `dnscache` Windows при активном VPN TUN (`neko-tun`) и IPv6 DNS роутера может тормозить резолв холодных `rr*.googlevideo.com` на 5-11с даже вне VPN: в `electron/main.ts` включен встроенный DoH Chromium (`app.configureHostResolver`, `secureDnsMode: 'automatic'`, `1.1.1.1` / `8.8.8.8`).
- Учёт прослушиваний на стороне YouTube (история, Listen again, рекомендации) как у веб-плеера: на старте трека пинг `videostats/playback` (`send_playback`), дальше пинги watchtime (`send_watchtime`) с **тем же cpn**, оба от имени аккаунта через `_yt_stats` (сессия ytmusicapi). По cpn YouTube привязывает время к записи истории: с разными cpn или без кук трек в истории есть, а в Listen again не попадает. `add_history_item` остался фолбеком для треков, играющих не со стрима YouTube.

### Нормализация громкости

Цель — **-14 LUFS** на обоих источниках, гейн `10^(-loudness/20)`.

- YouTube: `loudnessDb` из ответа плеера, но его шкала целится в **-7 LUFS**, поэтому в `extract_loudness` прибавляется `+7`. Поле `perceptualLoudnessDb` (= `loudnessDb - 7`) для этого не подходит — смещает в другую сторону.
- SoundCloud и YT-треки без `loudnessDb`: отдаём `loudness: null` сразу, замер идёт **фоном** командой `measure_loudness` (ffmpeg `ebur128=peak=true`, трек целиком: те же цифры, что `loudnorm`, но в 4-5 раз дешевле по CPU), до его прихода гейн стартует с типичных +6 дБ (≈0.5), не с 1.0; итог применяется плавным рампом. Результат кэшируется в IndexedDB по id трека, без TTL — громкость свойство аудио, а не подписанной ссылки.
- Замерочный стенд: `python/test_loudness.py` (`--selfcheck` — офлайн).

## Ключевые модули

| Что | Файл |
|---|---|
| Тип трека `YTMTrack` / `YTMArtist` | `src/api/yt.ts` |
| API-обёртки renderer→python | `src/api/yt.ts` |
| Плеер (очередь, воспроизведение, EQ, радио) | `src/api/player.ts` |
| Кэш stream URL (IndexedDB, TTL) + громкость (без TTL) | `src/api/cache.ts` |
| Фоновый замер громкости | `src/api/stream.ts` (`ensureLoudness`) |
| История прослушивания (IndexedDB) | `src/api/history.ts`, `src/api/historyManager.ts` |
| Тексты песен (панель, synced/static) | `src/components/organisms/LyricsView.tsx` |
| Python: поиск, стрим, рекомендации, история, SoundCloud (`search_alternatives`) | `python/api.py` |

### Тексты песен (`get_lyrics`)

Четыре источника **параллельно**, побеждает первый с таймкодами (synced > plain > instrumental):

- **LRCLIB** — точный запрос по artist/title/duration + нечёткий поиск (`_pick_lrclib`).
- **YT Music** (`_ytmusic`) — `get_watch_playlist(videoId)` → `lyrics` browseId → `get_lyrics(..., timestamps=True)`. Под капотом Musixmatch, ищет по videoId, поэтому находит там, где текстовый поиск промахивается. Миллисекунды переводим в LRC-строки. ~1.3с.
- **NetEase** через `syncedlyrics` (только в сборке — в dev-venv пакета нет, провайдер молча пропускается).
- Фолбэки после пула: **Genius** (парсинг `data-lyrics-container`), затем **lyrics.ovh** — оба plain-only.

Трек без вокала — не ошибка: LRCLIB отдаёт `instrumental: true`, YT Music — строки из одних `♪`. Такой ответ уходит на фронт как `instrumental` и рисует отдельный экран.

Проверка: `python/test_lyrics.py` (`--selfcheck` — офлайн: формат LRC и приоритет источников).

### UI (компоненты)

- Оболочка/сайдбар: `src/components/organisms/Sidebar.tsx` (навигация — state, без react-router; `ActiveView` в `App.tsx`).
- Страницы: `HomeView.tsx`, `SearchView.tsx`, `ArtistView.tsx`, `MainView.tsx` (лайки = playlist `LM`), `SettingsView.tsx`.
- Плеер-бар: `PlayerBar.tsx`; очередь: `QueuePanel.tsx`.
- Строки/карточки: `src/components/molecules/TrackRow.tsx`, `QueueItem.tsx`.
- Иконки — `lucide-react` (брендовых YT/SC нет — добавлять SVG в `src/assets`).

## Хранилище состояния

- **localStorage** (`ytm-*`): громкость, shuffle/repeat, autoplay, очередь+индекс, last-track, EQ, флаги истории/RPC/нормализации — см. `src/api/player.ts`.
- **IndexedDB**: кэш стримов (`cache.ts`), история (`history.ts`).
- **Синхронизация YT-лайков на ПК (`App.tsx`, `likedIndex.ts`, `formatting.py`, `player.ts`)**: `likedManager.sync()` запускается фоном при старте/`Ctrl+R`/F5 (с быстрым early-exit по fingerprint за 1 запрос); `python/backend/formatting.py` (`track_to_dict`) переносит `counterpart.videoId` в `likeTargetId` и `counterpart.likeStatus == 'LIKE'` в `likeStatus`; живые ответы `getAlbum`/`getPlaylistTracks` подмешивают подтвержденные `'LIKE'` в `likedIndex` через `observeServerLikedTracks()` (не перебивая явный unlike); `player.ts` сбрасывает `localStorage` немедленно при `track-like-updated` и матчит `likeTargetId`.
- **Файл**: `{userData}/window-config.json` (границы окна, путь к songs) — `electron/main.ts`.
- **Auth**: `browser.json` (куки Google) + ytmusicapi oauth.

## Конвенции

- Комментарии — только для неочевидной логики, на языке диалога.
- Новый код — в стиле окружающих файлов; компоненты по atomic-структуре (`atoms`/`molecules`/`organisms`). Строки UI — английские.
- Деплой идёт через GitHub Actions — **в `main` не вливать нерабочее**; фичи через ветки, мердж после стабилизации.
- **`python/api.py` не открывается инструментом Read** (~4200 строк, превышает лимит токенов) — а значит и Edit по нему не работает. Читать `sed -n`, править скриптом с `ast.parse` после.

## Визуальные правила

@DESIGN.md

## Текущая работа

Эпик **SoundCloud-гибрид + «Моя волна»** влит в `main`: команды `sc_*` в `python/backend/soundcloud.py`, UI - `src/components/organisms/MyWaveView.tsx`. По умолчанию лайки, вход и автообновление JWT работают через `electron/scLikes.ts` (`persist:soundcloud` + `session.fetch` + одноразовое окно проверки при DataDome 403); `sc_like_nodriver` остался как legacy-режим в настройках.

Открытые планы: [docs/superpowers/plans/](docs/superpowers/plans/) — `2026-07-01-mywave-curate-mix.md`, `2026-07-09-sc-offline-likes-plan.md`.

## Релизы

Push в `main` запускает workflow `Build & Release`: версия = max(последний Release + 1 патч, `version` из `package.json`), на выходе NSIS-установщик в GitHub Releases. Текущая — **7.0.12**.
Десктопный `release.yml` игнорирует изменения только в `mobile/**`, `.github/workflows/release-android.yml`, `public/**`, `api/**`, `vercel.json`, `CLAUDE.md`, `AGENTS.md`, `.agents/**`, `docs/**`. При пуше серии коммитов, где `HEAD` затрагивает только `mobile/**`, push-триггер `release.yml` может задержаться или не сработать: всегда проверять `gh run list` и при необходимости запускать `gh workflow run release.yml`.

**Android-релизы (`mobile/`):** собираются **только вручную** (`gh workflow run release-android.yml --repo Anfi1/goymusic --ref main -f notes="..."`, опционально `-f version=X.Y.Z`; вход называется `notes`, не `release_notes`), публикуются под тегом `android-vX.Y.Z` со статусом `--prerelease` (никогда не `--latest`, иначе сломаются `electron-updater`, `deps-watch.yml` и Windows `/download`). В CI использовать Node >= 22 (требование Capacitor 8 CLI) и предустановленный `${ANDROID_HOME}/cmdline-tools/latest/bin/sdkmanager` (не `android-actions/setup-android@v3`), а строки `notes`/`version` триммить средствами bash без `xargs`. Сайт (`public/index.html`, `api/download-android.js`) деплоится автоматически через Git-интеграцию Vercel при пуше в `main` и ищет `.apk` через `per_page=100` (+ 2-я страница) по максимальному semver.

Раз в 6 часов `Deps watch` (`.github/workflows/deps-watch.yml`) сверяет PyPI: если yt-dlp-ejs или pytubefix вышли позже последнего релиза, запускает `Build & Release`. Так починка расшифровки ссылок после смены плеера YouTube доезжает без коммита; ставится по-прежнему кнопкой обновления.
