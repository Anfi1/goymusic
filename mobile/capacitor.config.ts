import type { CapacitorConfig } from '@capacitor/cli';

const config: CapacitorConfig = {
  appId: 'com.goymusic.app',
  appName: 'GoyMusic',
  webDir: 'dist',
  // иначе debug-сборка пишет ответы плагинов в logcat, включая куки аккаунта
  loggingBehavior: 'none',
  server: {
    androidScheme: 'https',
  },
  plugins: {
    SystemBars: { style: 'DARK' },
  },
  android: {
    buildOptions: {
      releaseType: 'APK',
    }
  }
};

export default config;
