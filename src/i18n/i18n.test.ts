import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  LANG_STORAGE_KEY,
  detectDefaultLang,
  getLang,
  getLocaleTag,
  initI18n,
  pluralEn,
  pluralRu,
  setLang,
  subscribeLang,
  t,
  translate,
} from './index';
import { ru } from './locales/ru';
import { shell } from './locales/ru/shell';
import { views } from './locales/ru/views';
import { wave } from './locales/ru/wave';
import { modals } from './locales/ru/modals';

const FORBIDDEN_CHARS_RE = /[\u0451\u0401\u2014\u00b7]/;

function extractPlaceholders(text: string): string[] {
  const names = new Set<string>();
  const re = /\{(\w+)\}/g;
  let match: RegExpExecArray | null;
  while ((match = re.exec(text)) !== null) {
    names.add(match[1]);
  }
  return Array.from(names).sort();
}

function createMemoryStorage(initial: Record<string, string> = {}) {
  const store = new Map<string, string>(Object.entries(initial));
  return {
    getItem: vi.fn((key: string) => (store.has(key) ? store.get(key)! : null)),
    setItem: vi.fn((key: string, value: string) => {
      store.set(key, value);
    }),
    removeItem: vi.fn((key: string) => {
      store.delete(key);
    }),
    clear: vi.fn(() => {
      store.clear();
    }),
  };
}

describe('i18n runtime', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    setLang('en');
  });

  it('defaults to en in Node without localStorage or browser navigator', () => {
    expect(getLang()).toBe('en');
    expect(getLocaleTag()).toBe('en-US');

    vi.stubGlobal('localStorage', undefined);
    vi.stubGlobal('window', undefined);
    vi.stubGlobal('navigator', { language: 'ru-RU', userAgent: 'Node.js/26' });
    expect(detectDefaultLang()).toBe('en');

    vi.stubGlobal('navigator', undefined);
    expect(detectDefaultLang()).toBe('en');
  });

  it('detects language from localStorage before navigator.language', () => {
    vi.stubGlobal('localStorage', createMemoryStorage({ [LANG_STORAGE_KEY]: 'ru' }));
    vi.stubGlobal('navigator', { language: 'en-US' });
    expect(detectDefaultLang()).toBe('ru');

    vi.stubGlobal('localStorage', createMemoryStorage({ [LANG_STORAGE_KEY]: 'en' }));
    vi.stubGlobal('navigator', { language: 'ru-RU' });
    expect(detectDefaultLang()).toBe('en');
  });

  it('falls back to navigator.language when storage has no valid language', () => {
    vi.stubGlobal('localStorage', createMemoryStorage({ [LANG_STORAGE_KEY]: 'fr' }));
    vi.stubGlobal('navigator', { language: 'ru-RU' });
    expect(detectDefaultLang()).toBe('ru');

    vi.stubGlobal('navigator', { language: 'en-GB' });
    expect(detectDefaultLang()).toBe('en');
  });

  it('handles throwing localStorage gracefully', () => {
    vi.stubGlobal('localStorage', {
      getItem: () => {
        throw new Error('storage disabled');
      },
      setItem: () => {
        throw new Error('storage disabled');
      },
    });
    vi.stubGlobal('navigator', undefined);
    expect(detectDefaultLang()).toBe('en');
    expect(() => setLang('ru')).not.toThrow();
    expect(getLang()).toBe('ru');
  });

  it('switches language, persists to localStorage, syncs document and tray, and notifies subscribers', () => {
    const storage = createMemoryStorage();
    const doc = { documentElement: { lang: 'en' } };
    const setTrayLocale = vi.fn();

    vi.stubGlobal('localStorage', storage);
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', { bridge: { setTrayLocale } });

    const listener = vi.fn();
    const unsubscribe = subscribeLang(listener);

    setLang('ru');
    expect(getLang()).toBe('ru');
    expect(getLocaleTag()).toBe('ru-RU');
    expect(getLocaleTag('en')).toBe('en-US');
    expect(storage.setItem).toHaveBeenCalledWith(LANG_STORAGE_KEY, 'ru');
    expect(doc.documentElement.lang).toBe('ru');
    expect(setTrayLocale).toHaveBeenCalledWith('ru');
    expect(listener).toHaveBeenCalledTimes(1);

    setLang('ru');
    expect(listener).toHaveBeenCalledTimes(1);

    setLang('en');
    expect(getLang()).toBe('en');
    expect(getLocaleTag()).toBe('en-US');
    expect(storage.setItem).toHaveBeenCalledWith(LANG_STORAGE_KEY, 'en');
    expect(doc.documentElement.lang).toBe('en');
    expect(setTrayLocale).toHaveBeenCalledWith('en');
    expect(listener).toHaveBeenCalledTimes(2);

    unsubscribe();
    setLang('ru');
    expect(listener).toHaveBeenCalledTimes(2);
  });

  it('initI18n syncs current language to document and bridge without crashing if bridge is absent', () => {
    const doc = { documentElement: { lang: '' } };
    const setTrayLocale = vi.fn();

    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', { bridge: { setTrayLocale } });

    setLang('ru');
    doc.documentElement.lang = '';
    setTrayLocale.mockClear();

    initI18n();
    expect(doc.documentElement.lang).toBe('ru');
    expect(setTrayLocale).toHaveBeenCalledWith('ru');

    vi.stubGlobal('window', {});
    expect(() => initI18n()).not.toThrow();
  });

  it('pluralRu selects the right Russian form across edge cases', () => {
    const forms: [string, string, string] = ['{n} трек', '{n} трека', '{n} треков'];
    const cases: Array<[number, string]> = [
      [0, '{n} треков'],
      [1, '{n} трек'],
      [2, '{n} трека'],
      [4, '{n} трека'],
      [5, '{n} треков'],
      [11, '{n} треков'],
      [12, '{n} треков'],
      [14, '{n} треков'],
      [21, '{n} трек'],
      [22, '{n} трека'],
      [25, '{n} треков'],
      [101, '{n} трек'],
      [111, '{n} треков'],
      [121, '{n} трек'],
    ];

    for (const [n, expected] of cases) {
      expect(pluralRu(n, forms)).toBe(expected);
    }
  });

  it('pluralEn selects singular for 1 and plural otherwise', () => {
    const forms: [string, string] = ['{n} track', '{n} tracks'];
    expect(pluralEn(0, forms)).toBe('{n} tracks');
    expect(pluralEn(1, forms)).toBe('{n} track');
    expect(pluralEn(2, forms)).toBe('{n} tracks');
  });

  it('interpolates variables, supports plurals, and falls back to key when translation is missing', () => {
    expect(translate('en', 'Hello, {name}!', { name: 'World' })).toBe('Hello, World!');
    expect(translate('en', 'Missing {unknown}', { name: 'World' })).toBe('Missing {unknown}');
    expect(translate('ru', 'Untranslated key {count}', { count: 3 })).toBe('Untranslated key 3');

    expect(translate('en', '{n} track|{n} tracks', { n: 1 })).toBe('1 track');
    expect(translate('en', '{n} track|{n} tracks', { n: 5 })).toBe('5 tracks');
    // Untranslated plural key in ru falls back to 2-form English template safely
    expect(translate('ru', '{n} __test_item__|{n} __test_items__', { n: 1 })).toBe('1 __test_item__');
    expect(translate('ru', '{n} __test_item__|{n} __test_items__', { n: 5 })).toBe('5 __test_items__');

    const testKey = '__test_plural_key__ {n}|{n}s';
    const prev = ru[testKey];
    ru[testKey] = '{n} файл|{n} файла|{n} файлов';
    try {
      expect(translate('ru', testKey, { n: 1 })).toBe('1 файл');
      expect(translate('ru', testKey, { n: 2 })).toBe('2 файла');
      expect(translate('ru', testKey, { n: 11 })).toBe('11 файлов');
      setLang('ru');
      expect(t(testKey, { n: 21 })).toBe('21 файл');
    } finally {
      if (prev === undefined) {
        delete ru[testKey];
      } else {
        ru[testKey] = prev;
      }
    }
  });
});

describe('i18n Russian dictionary copy guard', () => {
  const slices: Array<{ name: string; dict: Record<string, string> }> = [
    { name: 'shell', dict: shell },
    { name: 'views', dict: views },
    { name: 'wave', dict: wave },
    { name: 'modals', dict: modals },
  ];

  it('has no conflicting duplicate keys across slices', () => {
    const seen = new Map<string, { slice: string; value: string }>();
    for (const { name, dict } of slices) {
      for (const [key, value] of Object.entries(dict)) {
        const existing = seen.get(key);
        if (existing) {
          expect(
            value,
            `Conflicting translation for "${key}" in ${existing.slice} vs ${name}`,
          ).toBe(existing.value);
        } else {
          seen.set(key, { slice: name, value });
        }
      }
    }
  });

  it('enforces forbidden character, non-empty, placeholder parity, and plural form rules for all ru entries', () => {
    const allEntries: Array<[string, string, string]> = [
      ...Object.entries(ru).map(([k, v]) => ['ru', k, v] as [string, string, string]),
      ...slices.flatMap(({ name, dict }) =>
        Object.entries(dict).map(([k, v]) => [name, k, v] as [string, string, string]),
      ),
    ];

    for (const [source, key, value] of allEntries) {
      expect(key, `${source}: forbidden char in key "${key}"`).not.toMatch(FORBIDDEN_CHARS_RE);
      expect(value, `${source}: forbidden char in value for "${key}"`).not.toMatch(FORBIDDEN_CHARS_RE);
      expect(value.trim().length, `${source}: empty translation for "${key}"`).toBeGreaterThan(0);

      expect(
        extractPlaceholders(value),
        `${source}: placeholder mismatch for "${key}"`,
      ).toEqual(extractPlaceholders(key));

      if (key.includes('|')) {
        const forms = value.split('|');
        expect(forms, `${source}: plural key "${key}" must have 3 Russian forms`).toHaveLength(3);
        for (const form of forms) {
          expect(form.trim().length, `${source}: empty plural form in "${key}"`).toBeGreaterThan(0);
        }
      }
    }
  });
});
