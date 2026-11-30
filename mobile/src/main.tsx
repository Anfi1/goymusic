import React from 'react'
import ReactDOM from 'react-dom/client'
import App from './App'
import { useLang } from './i18n'
import '@fontsource-variable/inter'
import './styles/theme.css'

// смена языка пересоздаёт дерево: строки берутся t() при рендере, а memo-компоненты сами не перерисуются.
// Плеер живёт в модулях, музыка не прерывается
function Root() {
  const lang = useLang()
  document.documentElement.lang = lang
  return <App key={lang} />
}

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>
)

// отладочный доступ из DevTools/CDP (chrome://inspect)
if (import.meta.env.DEV || localStorage.getItem('gm-debug')) {
  Promise.all([import('./api/yt'), import('./api/music'), import('./api/player'), import('./api/auth'), import('./api/http'), import('./api/comments'), import('./api/offline'), import('./api/overrides'), import('./api/lyrics'), import('./api/settings'), import('./api/soundcloud'), import('./api/yandex'), import('./api/spotify'), import('./api/audio-graph'), import('./api/preview'), import('./api/yandexMusic'), import('./api/source'), import('./api/yandexWave')])
    // через Proxy, а не копией: gm.audio следует за активным элементом плеера (живая привязка модуля)
    .then(mods => Object.assign(window, { gm: new Proxy({}, { get: (_, k) => k === 'ya' ? mods[15] : k === 'source' ? mods[16] : k === 'wave' ? mods[17] : (mods.find(m => k in m) as Record<PropertyKey, unknown> | undefined)?.[k] }) }))
}
