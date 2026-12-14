import { describe, expect, it } from 'vitest';
import { DICTIONARIES, setLang, t } from '../../src/ui/i18n.ts';

describe('i18n', () => {
  it('has the same keys in Spanish and English, none empty', () => {
    const es = Object.keys(DICTIONARIES.es).sort();
    const en = Object.keys(DICTIONARIES.en).sort();
    expect(en).toEqual(es);
    for (const lang of ['es', 'en'] as const) {
      for (const [k, v] of Object.entries(DICTIONARIES[lang])) expect(v.trim(), `${lang}:${k}`).not.toBe('');
    }
  });

  it('uses the same placeholders in both languages', () => {
    const ph = (s: string): string[] => (s.match(/\{[a-z]+\}/g) ?? []).sort();
    for (const k of Object.keys(DICTIONARIES.es) as (keyof typeof DICTIONARIES.es)[]) {
      expect(ph(DICTIONARIES.en[k]), k).toEqual(ph(DICTIONARIES.es[k]));
    }
  });

  it('defaults to Spanish, carries the required prototype label and substitutes variables', () => {
    expect(t('banner.prototype')).toBe('Prototipo de investigación — no usar para decisiones clínicas');
    expect(t('banner.synthetic')).toBe('Fantoma sintético');
    expect(t('conn.waiting', { s: 2, n: 3 })).toContain('2 s (intento 3)');
    setLang('en');
    expect(t('quilt.view', { i: 1, n: 8 })).toBe('View 1 of 8');
    setLang('es');
  });
});
