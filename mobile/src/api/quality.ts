export type Quality = 'high' | 'low'
export type QualitySetting = 'auto' | Quality

/** Поля Network Information API, которые нам нужны: в lib.dom его нет, в WebView Android есть */
export interface Connection {
  saveData?: boolean
  effectiveType?: string
}

const SLOW = ['slow-2g', '2g', '3g']

/** Качество потока: auto смотрит на сеть, без Network Information API сеть считается быстрой */
export function effectiveQuality(setting: QualitySetting, c: Connection = {}): Quality {
  if (setting !== 'auto') return setting
  return c.saveData || SLOW.includes(c.effectiveType ?? '') ? 'low' : 'high'
}
