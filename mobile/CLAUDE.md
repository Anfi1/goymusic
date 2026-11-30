# GoyMusic Mobile

Android-приложение (Capacitor 8 + React/TS), отдельный git-репозиторий внутри десктопного. Источники: YouTube Music (youtubei.js в WebView) и Яндекс Музыка (`src/api/yandex*.ts`).

- Сборка: `npm run build && npx cap sync android`, затем `gradlew assembleDebug` в `android/`. Готовый debug-APK копируется в `~/Downloads/GoyMusic.apk`.
- Проверки без устройства: `node scripts/check-yandex.ts`, `check-quality.ts`, `check-loudness.ts`, `check-popular.ts`.
- `android/*.gradle` после `cap sync` меняются только окончаниями строк: не коммитить.
- Спеки и планы: `docs/superpowers/`.

Визуальные правила:

@DESIGN.md
