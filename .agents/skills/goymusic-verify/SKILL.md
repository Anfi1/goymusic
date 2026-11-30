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

Всегда использовать `.\python\bin\python.exe` (не системный `python`):

```powershell
Push-Location python
.\bin\python.exe -m unittest test_backend_contract test_liked_songs test_home_sections test_youtube_channel -v
Pop-Location
if ($LASTEXITCODE -eq 0) {
  .\python\bin\python.exe .github\workflows\check-backend.py .\python\bin\python.exe .\python\api.py
}
```

> Важно: `check-backend.py` требует явные аргументы `<python_exe> <api_py>`.

## 3. Офлайн selfcheck при правках громкости или текстов

```powershell
.\python\bin\python.exe python\test_loudness.py --selfcheck
.\python\bin\python.exe python\test_lyrics.py --selfcheck
```

## 4. Мобильное приложение (`mobile/`) при правках Android/UI

```powershell
Push-Location mobile
node --test src/api/updater.test.ts
if ($LASTEXITCODE -eq 0) { npx tsc --noEmit }
if ($LASTEXITCODE -eq 0) { npm run build }
if ($LASTEXITCODE -eq 0) { npx cap sync android }
Pop-Location
```

- При правках нативного Android-кода или Gradle дополнительно собрать debug APK (без signing env):
  ```powershell
  $env:ANDROID_HOME = "C:\Users\Semir\AppData\Local\Android\Sdk"
  $env:JAVA_HOME = "C:\Program Files\Eclipse Adoptium\jdk-21.0.12.101-hotspot"
  Push-Location mobile\android
  .\gradlew.bat assembleDebug
  Pop-Location
  ```
- После `npx cap sync android` откатить CRLF-шум, если затронуты только окончания строк:
  `git checkout -- mobile/android/app/capacitor.build.gradle mobile/android/capacitor.settings.gradle`

## 5. Проверка состояния Git перед коммитом/пушем

- Для поиска по коду в `.worktrees/*` использовать `git grep` (не `rg`).
- Перед ребейзом или пушем выполнить `git fetch origin`: `deps-watch.yml` может добавить бот-коммит `chore: bump version to ...` в `origin/main`.
