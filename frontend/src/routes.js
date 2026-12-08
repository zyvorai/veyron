import { PAGE_ORDER } from './resources.js';

/** The page id in a hash that names no page (the console shows Overview then), else ''. */
export function unknownRoute(hash) {
  const h = String(hash || '');
  const id = h.startsWith('#/') ? h.slice(2) : '';
  return id && !PAGE_ORDER.includes(id) ? id : '';
}

export const noSuchPage = (id) => `There is no “${id.slice(0, 40)}” page, so this is Overview.`;
