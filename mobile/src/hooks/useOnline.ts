import { useSyncExternalStore } from 'react'

const subscribe = (l: () => void) => {
  addEventListener('online', l)
  addEventListener('offline', l)
  return () => { removeEventListener('online', l); removeEventListener('offline', l) }
}

/** Есть ли сеть; в WebView работает только с разрешением ACCESS_NETWORK_STATE */
export const useOnline = () => useSyncExternalStore(subscribe, () => navigator.onLine)
