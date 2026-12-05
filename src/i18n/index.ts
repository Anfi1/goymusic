import { useSyncExternalStore } from 'react';
import { ru } from './locales/ru';

export type Lang = 'en' | 'ru';
export type Vars = Record<string, string | number>;
export type TranslateFn = (key: string, vars?: Vars) => string;

export const LANG_STORAGE_KEY = 'goymusic-lang';

function readStoredLang(): Lang | null {
  try {
    if (typeof localStorage === 'undefined' || typeof localStorage.getItem !== 'function') {
      return null;
    }
    const stored = localStorage.getItem(LANG_STORAGE_KEY);
    return stored === 'ru' || stored === 'en' ? stored : null;
  } catch {
    return null;
  }
}

function writeStoredLang(lang: Lang): void {
  try {
    if (typeof localStorage !== 'undefined' && typeof localStorage.setItem === 'function') {
      localStorage.setItem(LANG_STORAGE_KEY, lang);
    }
  } catch {
    // Ignore storage write errors in restricted environments
  }
}

function syncRuntimeLocale(lang: Lang): void {
  if (typeof document !== 'undefined' && document.documentElement) {
    document.documentElement.lang = lang;
  }
  if (typeof window !== 'undefined') {
    (window as any)?.bridge?.setTrayLocale?.(lang);
  }
}

function isNonBrowserNode(): boolean {
  return (
    typeof window === 'undefined' &&
    typeof navigator !== 'undefined' &&
    typeof navigator.userAgent === 'string' &&
    navigator.userAgent.startsWith('Node.js')
  );
}

export function detectDefaultLang(): Lang {
  const stored = readStoredLang();
  if (stored) return stored;
  if (
    !isNonBrowserNode() &&
    typeof navigator !== 'undefined' &&
    typeof navigator.language === 'string' &&
    navigator.language.toLowerCase().startsWith('ru')
  ) {
    return 'ru';
  }
  return 'en';
}

let currentLang: Lang = detectDefaultLang();
const listeners = new Set<() => void>();

export function subscribeLang(cb: () => void): () => void {
  listeners.add(cb);
  return () => {
    listeners.delete(cb);
  };
}

export function getLang(): Lang {
  return currentLang;
}

export function setLang(lang: Lang): void {
  const changed = currentLang !== lang;
  currentLang = lang;
  writeStoredLang(lang);
  syncRuntimeLocale(lang);
  if (changed) {
    for (const cb of listeners) {
      cb();
    }
  }
}

export function initI18n(): void {
  syncRuntimeLocale(currentLang);
}

export function getLocaleTag(lang: Lang = currentLang): 'ru-RU' | 'en-US' {
  return lang === 'ru' ? 'ru-RU' : 'en-US';
}

export function pluralRu(n: number, forms: [string, string, string]): string {
  if (!Number.isFinite(n)) return forms[2];
  const abs = Math.abs(Math.trunc(n));
  const mod10 = abs % 10;
  const mod100 = abs % 100;
  if (mod10 === 1 && mod100 !== 11) return forms[0];
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return forms[1];
  return forms[2];
}

export function pluralEn(n: number, forms: [string, string]): string {
  return Math.abs(n) === 1 ? forms[0] : forms[1];
}

export function translate(lang: Lang, key: string, vars?: Vars): string {
  let raw = lang === 'ru' ? (ru[key] ?? key) : key;
  if (raw.includes('|') && vars && typeof vars.n === 'number') {
    const parts = raw.split('|');
    if (lang === 'ru' && parts.length === 3) {
      raw = pluralRu(vars.n, [parts[0], parts[1], parts[2]]);
    } else if (parts.length >= 2) {
      raw = pluralEn(vars.n, [parts[0], parts[1]]);
    }
  }
  if (!vars) return raw;
  return raw.replace(/\{(\w+)\}/g, (match, name) =>
    Object.prototype.hasOwnProperty.call(vars, name) ? String(vars[name]) : match,
  );
}

export function t(key: string, vars?: Vars): string {
  return translate(currentLang, key, vars);
}

const tEn: TranslateFn = (key, vars) => translate('en', key, vars);
const tRu: TranslateFn = (key, vars) => translate('ru', key, vars);

export function useI18n(): {
  lang: Lang;
  setLang: (lang: Lang) => void;
  t: TranslateFn;
  localeTag: 'ru-RU' | 'en-US';
} {
  const lang = useSyncExternalStore(subscribeLang, getLang, getLang);
  return {
    lang,
    setLang,
    t: lang === 'ru' ? tRu : tEn,
    localeTag: getLocaleTag(lang),
  };
}

export function useT(): TranslateFn {
  const lang = useSyncExternalStore(subscribeLang, getLang, getLang);
  return lang === 'ru' ? tRu : tEn;
}
