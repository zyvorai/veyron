import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { contrast, over, parseColor, readTokens, resolve } from '../contrast.js';
import { nextTheme, resolveTheme, normalizeTheme } from '../theme.js';

const css = readFileSync(new URL('../styles.css', import.meta.url), 'utf8');
const c = (v) => {
  const p = parseColor(v);
  if (!p) throw new Error(`unparseable colour ${v}`);
  return p;
};

describe('contrast helpers', () => {
  it('computes known ratios', () => {
    expect(contrast(c('#000'), c('#fff'))).toBeCloseTo(21, 0);
    expect(contrast(c('#777'), c('#fff'))).toBeCloseTo(4.48, 1);
    expect(parseColor('rgba(255, 255, 255, 0.5)')).toEqual([255, 255, 255, 0.5]);
    expect(parseColor('nonsense')).toBeNull();
  });
});

describe('theme preference', () => {
  it('cycles dark, light, system', () => {
    expect(nextTheme('dark')).toBe('light');
    expect(nextTheme('light')).toBe('system');
    expect(nextTheme('system')).toBe('dark');
  });
  it('resolves system from the OS preference', () => {
    expect(resolveTheme('system', true)).toBe('dark');
    expect(resolveTheme('system', false)).toBe('light');
    expect(resolveTheme('light', true)).toBe('light');
  });
  it('defaults to dark and rejects junk', () => {
    expect(normalizeTheme('')).toBe('dark');
    expect(normalizeTheme('sepia')).toBe('dark');
    expect(normalizeTheme('system')).toBe('system');
  });
});

// [foreground token, background tokens]
const SURFACES = ['--bg-page', '--bg-elevated', '--bg-elevated-2'];
const CARDS = ['--bg-page', '--bg-elevated'];
const TEXT = [
  ['--text-primary', SURFACES],
  ['--text-secondary', SURFACES],
  ['--text-tertiary', SURFACES],
  ['--apple-link', CARDS],
  ['--accent', CARDS],
  ['--danger', CARDS],
  ['--accent-green-text', CARDS],
  ['--accent-amber-text', CARDS],
  ['--accent-cyan-text', CARDS],
  ['--accent-purple-text', CARDS],
  ['--tone-sky', CARDS],
  ['--tone-violet', CARDS],
  ['--tone-emerald', CARDS],
  ['--tone-amber', CARDS],
  ['--tone-rose', CARDS],
];
// Status badges sit on a translucent tint of their own colour, over a card.
const BADGES = [
  ['--success-text', '--success-bg'],
  ['--warning-text', '--warning-bg'],
  ['--danger', '--danger-bg'],
  ['--accent-cyan-text', '--info-bg'],
  ['--text-secondary', '--fill-tertiary'],
];

const base = readTokens(css, ':root');
for (const [name, selector] of [['light', ':root'], ['dark', '[data-theme="dark"]']]) {
  describe(`${name} theme meets WCAG AA (4.5:1)`, () => {
    const t = { ...base, ...readTokens(css, '[data-theme="light"]'), ...(name === 'dark' ? readTokens(css, selector) : {}) };
    const get = (tok) => c(resolve(t, tok));
    const cases = TEXT.flatMap(([fg, bgs]) => bgs.map((bg) => [fg, bg]));
    it.each(cases)('%s on %s', (fg, bg) => {
      expect(resolve(t, fg), fg).toBeDefined();
      expect(contrast(get(fg), get(bg))).toBeGreaterThanOrEqual(4.5);
    });
    it.each(BADGES)('badge %s on %s', (fg, bg) => {
      const flat = over(get(bg), get('--bg-elevated'));
      expect(contrast(get(fg), flat)).toBeGreaterThanOrEqual(4.5);
    });
    it.each(['--hero-ink', '--hero-ink-2', '--hero-accent'])('hero %s on the hero base', (fg) => {
      expect(contrast(get(fg), c(name === 'dark' ? '#000000' : '#fbfbfd'))).toBeGreaterThanOrEqual(4.5);
    });
    it('white on the primary button fill', () => {
      expect(contrast(c('#ffffff'), get('--apple-blue'))).toBeGreaterThanOrEqual(4.5);
    });
  });
}
