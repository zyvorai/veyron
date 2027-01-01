import { PAGE_ORDER } from './resources.js';

/** The tabs of a VM's own page, in order. The URL carries them lower-cased. */
export const VM_TABS = ['Info', 'Events', 'Logs', 'Guest', 'Network', 'Protection', 'YAML', 'Ops'];

/** `#/vm/<namespace>/<name>[/<tab>]` to `{ns, name, tab}`, or null when the hash is not one. */
export function parseVmRoute(hash) {
  const m = /^#\/vm\/([^/]+)\/([^/]+)(?:\/([a-z]+))?$/.exec(String(hash || ''));
  if (!m) return null;
  const tab = m[3] ? VM_TABS.find((t) => t.toLowerCase() === m[3]) : 'Info';
  if (!tab) return null;
  try {
    return { ns: decodeURIComponent(m[1]), name: decodeURIComponent(m[2]), tab };
  } catch {
    return null;
  }
}

export function vmHash(ns, name, tab = 'Info') {
  const base = `#/vm/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`;
  return tab === 'Info' ? base : `${base}/${tab.toLowerCase()}`;
}

/** Statuses whose reason is in the machine's events, so opening one lands there. */
const TROUBLE = new Set(['Failed', 'Degraded', 'Error', 'Provisioning', 'Pending']);

/** Where "Open" on a machine goes: its own page, on Events when something is wrong with it. */
export function vmRouteFor(id, status) {
  const [ns, name] = String(id).split('/');
  if (!ns || !name) return null;
  return { ns, name, tab: TROUBLE.has(status) ? 'Events' : 'Info' };
}

export const sameVmRoute = (a, b) => !!a && !!b && a.ns === b.ns && a.name === b.name && a.tab === b.tab;

/** The page id in a hash that names no page (the console shows Overview then), else ''. */
export function unknownRoute(hash) {
  const h = String(hash || '');
  const id = h.startsWith('#/') ? h.slice(2) : '';
  return id && !PAGE_ORDER.includes(id) && !parseVmRoute(h) ? id : '';
}

export const noSuchPage = (id) => `There is no “${id.slice(0, 40)}” page, so this is Overview.`;
