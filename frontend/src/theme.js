import { getSavedTheme, setSavedTheme } from './api.js';

/** Theme preference: 'dark' | 'light' | 'system'. Resolved theme: 'dark' | 'light'. */
export const THEMES = ['dark', 'light', 'system'];

export function normalizeTheme(t) {
  return THEMES.includes(t) ? t : 'dark';
}

/** Cycle used by the nav toggle: dark, light, then follow the system. */
export function nextTheme(t) {
  return t === 'dark' ? 'light' : t === 'light' ? 'system' : 'dark';
}

export function resolveTheme(pref, prefersDark) {
  return pref === 'system' ? (prefersDark ? 'dark' : 'light') : pref;
}

export const readThemePref = () => normalizeTheme(getSavedTheme());
export const writeThemePref = (t) => setSavedTheme(normalizeTheme(t));

export function systemPrefersDark() {
  return typeof window !== 'undefined' && !!window.matchMedia?.('(prefers-color-scheme: dark)').matches;
}

/** Paint the resolved theme on <html> and keep the browser chrome colour in step. */
export function applyTheme(pref) {
  const shown = resolveTheme(pref, systemPrefersDark());
  document.documentElement.setAttribute('data-theme', shown);
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content', shown === 'dark' ? '#000000' : '#ffffff');
  return shown;
}
