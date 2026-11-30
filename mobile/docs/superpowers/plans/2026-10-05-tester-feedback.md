# Отзыв тестера 2026-10-05: план

Репо: `goymusic-mobile-mvp` (Capacitor 8 + React + youtubei.js 17, Android). Рабочая копия: worktree
`D:/CSharpProjects/gm-mobile-feedback`, ветка `feat/tester-feedback`.
Спек: отзыв тестера (ниже дословно по смыслу), отдельного spec-файла нет.

Отзыв:
1. После автоостановки воспроизведения из-за отключения блютуз-наушников иконка в плеере не меняется на паузу.
   Если трек уже стоял на паузе, после отключения блютуза не запускать (если Android сам так не делает, ничего не нужно).
2. В плеере в «...» режим Low quality: на 3G работает быстрее, при выключении снова быстро качает хорошее качество.
   Кнопка «Скачать» всегда хорошее качество. Лучше автоматическое определение с переключением, и прединициализация
   перед стартом самого первого трека.
3. В оригинальном YouTube Music треки громче.
4. В «Listen again» мало карточек: у YouTube Music три страницы сетки почти полные (на последней не хватает одной),
   у нас две полные и на третьей два трека.
5. Если из большого плеера можно перейти к треку, добавить «>». Какие-то кнопки синие, сделать белыми.

## Global Constraints

- Комментарии в коде только для неочевидной логики, на русском. Стиль окружающего кода (без точки с запятой, 2 пробела).
- Строки UI английские через `t('...')` из `src/i18n.ts`, русский перевод добавлять в `src/i18n.ru.ts` (ключи по алфавиту).
- В UI-текстах не использовать «·» и «—» как разделители.
- Проверка каждой задачи: `npx tsc --noEmit -p .` и `npm run build` без ошибок. Самопроверки — `node scripts/check-*.ts`.
- Коммиты на русском в стиле истории (`feat: ...`, `fix: ...`). Без push.
- Не трогать `D:/CSharpProjects/goymusic/goymusic-mobile-mvp` (там незакоммиченная работа), работать только в worktree.

---

### Task 1: Громкость как у YouTube Music

YouTube Music нормализует к своей шкале, где `loudnessDb = 0` это -7 LUFS, и только ослабляет: громкость элемента
`min(1, 10^(-loudnessDb/20))`. Мы целимся в -14 LUFS (`gainFor` в `src/api/loudness.ts`: `10^(-(loudnessDb + 7)/20)`),
то есть типичный трек у нас на 7 дБ тише.

- `gainFor(loudnessDb)` → `10 ** (-loudnessDb / 20)` (цель -7 LUFS, как у YouTube Music). `null` по-прежнему 1.
- YouTube играет через обычный элемент, потолок там 1 (`setLevel` в `audio-graph.ts`): поведение совпадёт с YTM 1:1.
  Источники через Web Audio (SoundCloud, файлы, HLS) поднимаются до `MAX_BOOST`, пики ловит лимитер -1,5 dBFS: не трогать.
- Исправить комментарии, где упоминается цель -14 LUFS (`loudness.ts`, `player.ts` ~стр. 124, `overrides.ts`, `yt.ts`,
  `audio-graph.ts` про «-18..-20 LUFS доходит до -14»), чтобы они говорили о -7 LUFS / уровне YouTube Music.
- Шкала `loudnessDb = LUFS + 7` (overrides.ts) не меняется: меняется только цель.
- `scripts/check-loudness.ts`: добавить assert, что `gainFor(0) === 1`, `gainFor(6)` ≈ 0.501, `gainFor(null) === 1`.

### Task 2: Отключение блютуз-наушников ставит паузу и иконку паузы

Android при отключении наушников шлёт `AudioManager.ACTION_AUDIO_BECOMING_NOISY`. Сейчас его никто не слушает,
поэтому звук останавливается без события `pause` в JS (или вообще не останавливается штатно), и `state.playing` остаётся true.

- В патче плагина `@capgo/capacitor-media-session` (`patches/@capgo+capacitor-media-session+8.0.32.patch`, правки в
  `node_modules/@capgo/capacitor-media-session/android/...`) зарегистрировать `BroadcastReceiver` на
  `ACTION_AUDIO_BECOMING_NOISY` в `MediaSessionPlugin.load()` (контекст приложения, снять в `handleOnDestroy`), который
  вызывает уже существующий путь `actionCallback("pause")` (так же, как кнопка паузы шторки). На Android 13+ при
  регистрации ресивера системного broadcast флаг экспорта не нужен для системных action, но `registerReceiver` с
  `Context.RECEIVER_NOT_EXPORTED` на API 33+ безопасен — использовать `ContextCompat.registerReceiver(..., RECEIVER_NOT_EXPORTED)`
  или эквивалент, чтобы сборка и рантайм на API 34/35 не падали.
- Патч перегенерировать: `npx patch-package @capgo/capacitor-media-session`. Ловушка Windows: перед этим удалить
  `node_modules/@capgo/capacitor-media-session/android/build` (иначе "Filename too long"). Патч уже содержит правки
  (лайк, повтор, пробуждение WebView `wakeWebView`) — они должны остаться.
- JS (`src/api/player.ts`): обработчик `MediaSession.setActionHandler({ action: 'pause' })` сейчас `audio.pause()`.
  Сделать функцию `pause()` (экспорт, рядом с `play()`), которая ставит паузу элементу и, если элемент уже стоял на паузе
  (событие `pause` не придёт), всё равно приводит состояние к паузе: `set({ playing: false })` и
  `MediaSession.setPlaybackState({ playbackState: 'paused' })`. Трек на паузе после отключения не запускается
  (ничего не вызывает play). `toggle()` использует ту же `pause()`.
- Страховка: на `App` `resume` (`@capacitor/app`, как уже сделано в `App.tsx` для `adoptLastPlayed`) сверять
  `state.playing` с `!audio.paused` и чинить расхождение. Не через `visibilitychange` (см. комментарий в App.tsx).

### Task 3: Качество звука: авто / высокое / низкое

Сейчас `getStream` (`src/api/yt.ts`) всегда берёт `info.chooseFormat({ type: 'audio', quality: 'best' })`.

- `src/api/settings.ts`: поле `quality: 'auto' | 'high' | 'low'`, по умолчанию `'auto'`.
- Эффективное качество (`'high' | 'low'`): `auto` → `'low'`, если `navigator.connection?.saveData` или
  `navigator.connection?.effectiveType` в `['slow-2g', '2g', '3g']`; иначе `'high'`. Без Network Information API → `'high'`.
  Функцию держать чистой (вход: настройка и `{ saveData, effectiveType }`), самопроверка `scripts/check-quality.ts`
  в стиле `scripts/check-loudness.ts`.
- `getStream(videoId, quality = 'high')`: для `'low'` аудио-формат с наименьшим битрейтом (opus 249 / m4a 139, ~50 кбит/с);
  для `'high'` как сейчас. Посмотреть в исходниках youtubei.js, что даёт `chooseFormat` с `quality: 'bestefficiency'`
  для аудио; если не наименьший битрейт, выбрать вручную из `info.streaming_data.adaptive_formats` (audio-only, min bitrate).
- `streamOf(id, quality = 'high')` (`src/api/overrides.ts`) пробрасывает качество только в YouTube-путь; файл и SoundCloud без изменений.
- Скачивание (`downloadTrack` в `src/api/offline.ts`) всегда `'high'` (значение по умолчанию, явно не передавать low).
- Плеер (`src/api/player.ts`): `resolve()` запрашивает поток с текущим эффективным качеством; кэш `streams` ключевать
  по `id` + качество, чтобы после выключения low не взялась закэшированная low-ссылка. `prepareNext` берёт то же качество.
- Переключение на ходу: при смене эффективного качества (смена настройки или событие `navigator.connection` `change`)
  текущий трек, если он играет из сети с YouTube (не скачанный файл, не SoundCloud/файл-замена), перезагружается с той же
  позиции с сохранением play/pause: `load(state.index, !audio.paused, audio.currentTime)`. Если качество не изменилось,
  ничего не делать. Во время `state.loading` не перезагружать (новый `load` возьмёт новое качество сам).
- Прединициализация: на старте приложения (когда восстановлена очередь из localStorage и есть сеть) заранее
  резолвить поток текущего трека и греть соединение (`resolve(current).then(warmConnection)`), без воспроизведения,
  чтобы первый тап «play» стартовал сразу. Делать после `warmPoToken` (сейчас `setTimeout(warmPoToken, 3000)` в конце
  player.ts) — минтер нужен для резолва; разумно завязать это на тот же старт.
- UI: в меню «...» большого плеера (`TrackMenu` с `fromPlayer`, `src/components/organisms/TrackMenu.tsx`) пункт
  качества, циклически Auto → Low → High → Auto. Подпись показывает текущее значение, у Auto ещё и фактическое:
  `Quality: Auto (Low)` / `Quality: Low` / `Quality: High` (через `t()` с параметрами, переводы в i18n.ru.ts:
  «Качество: авто (низкое)» и т.п.). Меню после тапа можно не закрывать, если это естественно для `ContextMenu`;
  иначе закрыть и показать тост с новым значением. Иконка из lucide-react (например `Gauge` или `SignalLow`).
- Ссылка googlevideo для low живёт так же (expire), логику expires не трогать.

### Task 4: «Listen again»: столько же карточек, сколько у YouTube Music

Сетка `Listen again` на главной (`toShelf` в `src/api/music.ts`, `GridPager` в `src/components/molecules/Shelf.tsx`,
9 карточек на страницу) показывает ~20 элементов, YouTube Music ~26.

- Сначала выяснить причину на живых данных (эмулятор с залогиненным аккаунтом, CDP; см. раздел «Проверка на эмуляторе»):
  сколько элементов в сыром ответе полки (`yt.music.getHomeFeed()` → секция Listen again → `contents.length`) и сколько
  после `items()`/`toItem`. Если `toItem` отбрасывает часть элементов — чинить разбор (неизвестный `item_type`/pageType).
  Если сервер (клиент WEB_REMIX) отдаёт меньше — добирать из страницы `FEmusic_listen_again` (`getBrowse`) элементы,
  которых нет в полке, до 27 (три полные страницы сетки), без дублей, порядок полки сохранить, добор в хвост.
  Добор не должен задерживать первую отрисовку главной: либо параллельно с лентой, либо дорисовка по готовности —
  выбрать по замеру времени `getBrowse('FEmusic_listen_again')`; если он дорогой (>~700 мс), догружать после показа.
- Отчёт должен содержать фактические цифры (сырые/после разбора/после добора).

### Task 5: Большой плеер: белые кнопки и «>» у перехода

`src/components/organisms/NowPlaying.tsx` + `NowPlaying.module.css`.

- Синий (`--accent: #89b4fa` из `src/styles/theme.css`) в большом плеере: активные shuffle/repeat (`.on`), включённые
  тексты/комментарии (`.panelOn`), полоса перемотки и элементы A-B в `SeekBar`. Сделать их белыми, как в YouTube Music:
  переопределить `--accent` (белый, `var(--text-main)` или `#fff`) и `--accent-soft` (`rgba(255, 255, 255, 0.12)`)
  на корневом элементе экрана плеера (`.screen`), а не править каждое правило. Проверить, что на белом ничего не
  потерялось (текст поверх `--accent`-фона, например бейджи/кнопки в SeekBar, должен остаться читаемым — если где-то
  текст цвета фона страницы на `--accent`, проверить контраст).
- Название трека, когда по нему можно перейти к альбому (кнопка `.titleBtn`, условие `track.albumId || track.album`),
  получает `ChevronRight` (lucide-react) сразу после названия, по вертикали по центру строки, цвет `var(--text-sub)`,
  размер под кегль названия. Бегущая строка (`Marquee`) не должна наезжать на шеврон: шеврон вне бегущей части.
  Если перейти нельзя — шеврона нет. Строку артиста не трогать.
- Мини-плеер и остальное приложение остаются синими (переопределение только в большом плеере).

---

## Проверка на эмуляторе (для задач, где нужны живые данные)

- AVD `goytest` запущен, приложение `com.goymusic.mvp`. Сборка и установка из worktree:
  `bash C:/Users/Semir/AppData/Local/Temp/claude/d--CSharpProjects-goymusic/b0253de8-3352-4bed-b01c-e05e986394a7/scratchpad/deploy.sh`
- JS в WebView: `node C:/Users/Semir/AppData/Local/Temp/claude/d--CSharpProjects-goymusic/b0253de8-3352-4bed-b01c-e05e986394a7/scratchpad/cdp.mjs "<js>"`
  (выражение await'ится; `localStorage['gm-debug']=1` вешает модули на `window.gm` после перезапуска — см. `src/main.tsx`).
- adb: `C:/Users/Semir/AppData/Local/Android/Sdk/platform-tools/adb`. Скриншот только из Bash: `adb exec-out screencap -p > f.png`.
- Не читать `browser.json` и файлы кук.
