# GoyMusic Mobile

Android-приложение (Capacitor 8 + React 19 + TypeScript + Vite 8, `applicationId: com.goymusic.app`) в папке `mobile/` монорепозитория `Anfi1/goymusic`. Источники: YouTube Music (`youtubei.js` в WebView) и Яндекс Музыка (`src/api/yandex*.ts`).

- Сборка локально: `npm run build`, `npx cap sync android`, затем `.\gradlew.bat assembleDebug` в `android/` (работает без signing env; `ANDROID_HOME` в `C:\Users\Semir\AppData\Local\Android\Sdk`, JDK 21).
- Тесты и проверки без устройства: `node --test src/api/updater.test.ts`, `npx tsc --noEmit`, `node scripts/check-yandex.ts`, `check-quality.ts`, `check-loudness.ts`, `check-popular.ts`.
- `android/*.gradle` после `cap sync` меняются только окончаниями строк: не коммитить.
- Релизы и автообновление: публикация идет вручную через `.github/workflows/release-android.yml` (`workflow_dispatch`, теги `android-vX.Y.Z`, флаг `--prerelease`, постоянный `com.goymusic.app` не менять). Встроенный апдейтер (`AppUpdaterPlugin.java` + `src/api/updater.ts`) запрашивает GitHub Releases с `per_page=100` (+ fallback на 2-ю страницу) и выбирает максимальный semver, т.к. частые Windows-релизы выталкивают `android-v*` с коротких страниц.
- Инварианты морфа `NowPlaying`: не кэшировать `layoutMorph()`/`measureMorph()` между состояниями (иначе при открытии очереди во время `k > 0` или смене паузы фиксируются сбитые координаты); перед замером в `layoutMorph()` обязательно сбрасывать `k -> 0` и `--p -> 0`, используя Read -> Write батчинг; не добавлять `contain`/`will-change: transform` на `.queuePage` и `will-change: translate, scale` на `.morph > *`.
- Спеки и планы: `docs/superpowers/`.

Визуальные правила:

@DESIGN.md
