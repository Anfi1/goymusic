---
name: goymusic-verify
description: >-
  Run the full GoyMusic verification suite (Vitest, TypeScript and Vite production build,
  bundled Python unit tests, offline loudness/lyrics selfchecks, packaged backend checks,
  and Capacitor Android mobile build/tests) on Windows PowerShell before committing or releasing.
---

# GoyMusic Verification Runbook

Выполнять из корня активного репозитория или worktree на Windows PowerShell.

## 1. Frontend, Electron и CSS-токены

```powershell
npm test
if ($LASTEXITCODE -eq 0) { npm run build }
```

Проверяет все Vitest-тесты (`src/**/*.test.ts`, включая `src/styles/tokens.test.ts` и `dedupPerf.test.ts`), строгий `tsc` и сборку `dist/` + `dist-electron/`.

## 2. Python-тесты и контрактные проверки (через bundled Python)

Всегда использовать bundled Python (`.\python\bin\python.exe`, не системный `python`). В git worktree каталог `python\bin` отсутствует (он в `.gitignore`), поэтому указывать путь к основному репозиторию: `d:\CSharpProjects\goymusic\python\bin\python.exe`.

```powershell
$py = if (Test-Path .\python\bin\python.exe) { (Resolve-Path .\python\bin\python.exe).Path } else { "d:\CSharpProjects\goymusic\python\bin\python.exe" }
Push-Location python
# Embedded python313._pth игнорирует CWD в git worktree, поэтому запускаем через discover -s . -t .
$rc = 0
foreach ($pat in @("test_backend_contract.py", "test_liked_songs.py", "test_home_sections.py", "test_youtube_channel.py")) {
  & $py -m unittest discover -s . -t . -p $pat -v
  if ($LASTEXITCODE -ne 0) { $rc = $LASTEXITCODE; break }
}
Pop-Location
if ($rc -eq 0) {
  & $py .github\workflows\check-backend.py $py .\python\api.py
  Remove-Item -LiteralPath .\botguard_server.js, .\ejs_server.js -ErrorAction SilentlyContinue
}
```

> Важно: `check-backend.py` требует явные аргументы `<python_exe> <api_py>`.

## 3. Офлайн selfcheck при правках громкости или текстов

```powershell
& $py python\test_loudness.py --selfcheck
& $py python\test_lyrics.py --selfcheck
```

## 4. Мобильное приложение (`mobile/`) при правках Android/UI

```powershell
Push-Location mobile
node --test (Get-ChildItem -Recurse -Filter "*.test.ts" src | ForEach-Object { $_.FullName })
if ($LASTEXITCODE -eq 0) { npx tsc --noEmit }
if ($LASTEXITCODE -eq 0) { npm run build }
if ($LASTEXITCODE -eq 0) { npx cap sync android }
Pop-Location
```

- При правках Yandex или «Моей волны» дополнительно прогнать `node scripts/check-yandex.ts` из `mobile/`.
- При правках нативного Android-кода или Gradle дополнительно собрать debug APK (без signing env):
  ```powershell
  $env:ANDROID_HOME = "C:\Users\Semir\AppData\Local\Android\Sdk"
  $env:JAVA_HOME = "C:\Program Files\Eclipse Adoptium\jdk-21.0.12.101-hotspot"
  Push-Location mobile\android
  .\gradlew.bat assembleDebug
  Pop-Location
  ```
- При правках жестов, анимаций или мобильного UI (`NowPlaying`, `StackPage`, `BottomSheet`, `PullToRefresh`, `QueuePanel`, `SettingsView`, `gestures.ts`) дополнительно прогнать живую проверку в `agent-browser` (`390x844`):
  1. Свайп закрытия очереди и немедленный свайп вниз по плееру до завершения анимации очереди (плеер закрывается и не залипает).
  2. Срыв жеста (`touchcancel`), касание вторым пальцем (palm-slip), ранний отпуск и повторный захват в фазе settle для `NowPlaying`, `StackPage` и `BottomSheet`.
  3. Сверка позиций обложки и кнопок морфа в покое и в середине перехода (`diff < 1px`), а также отсутствие обрезки текстов/placeholder на ширине `390px`.
- После `npx cap sync android` откатить CRLF-шум, если затронуты только окончания строк:
  `git checkout -- mobile/android/app/capacitor.build.gradle mobile/android/capacitor.settings.gradle`

## 5. Проверка состояния Git, логов и CI

- Для поиска по коду в `.worktrees/*` использовать `git grep` (не `rg`).
- Перед ребейзом или пушем выполнить `git fetch origin`: `deps-watch.yml` или `release.yml` могут добавить бот-коммит `chore: bump version to ...` в `origin/main`.
- После пуша в `main` (особенно смешанных desktop+mobile коммитов) проверять статус сборок через `gh run list --repo Anfi1/goymusic --limit 5`.
- Для диагностики живого установленного ПК-приложения: логи лежат в `C:\Users\Semir\AppData\Local\Programs\GoyMusic\resources\app.log`, куки Google в `%APPDATA%\GoyMusic\browser.json`.
