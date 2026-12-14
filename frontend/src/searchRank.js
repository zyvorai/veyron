/** Ranking for the ⌘K palette: name matches first, no fuzzy noise. */

/** Extra words that should find a page, keyed by page id. */
export const PAGE_KEYWORDS = {
  vms: ['vm', 'vms', 'virtual machine', 'servers', 'instances'],
  hosts: ['node', 'nodes', 'hosts', 'servers'],
  pvcs: ['disk', 'disks', 'volume', 'storage', 'pvc', 'persistent'],
  orphans: ['unused', 'disk', 'disks', 'leftover'],
  storagehealth: ['disk', 'disks', 'capacity', 'usage'],
  snapshots: ['snapshot', 'restore', 'point in time'],
  events: ['event', 'log', 'logs', 'activity', 'timeline'],
  audit: ['log', 'logs', 'history', 'changes', 'who'],
  settings: ['setting', 'preferences', 'options', 'config', 'configuration', 'accounts', 'policy'],
  users: ['user', 'accounts', 'rbac', 'roles', 'people', 'login'],
  alerts: ['alert', 'warnings', 'notifications'],
  findings: ['finding', 'vulnerabilities', 'cve', 'risks'],
  networks: ['network', 'vlan', 'cidr'],
  netpols: ['firewall', 'policy', 'policies', 'ingress'],
  templates: ['template', 'os', 'images', 'catalog'],
  images: ['image', 'iso', 'isos', 'golden'],
  costs: ['cost', 'billing', 'budget', 'price', 'spend'],
  health: ['healthy', 'status', 'checks'],
  mission: ['home', 'dashboard', 'overview', 'fleet'],
  console: ['consoles', 'vnc', 'screen', 'terminal'],
};

const norm = (s) => String(s || '').toLowerCase();
const words = (s) => norm(s).split(/[^a-z0-9]+/).filter(Boolean);

/** Score one haystack for one token; 0 means no match. */
function tokenScore(hay, tok) {
  const h = norm(hay);
  if (!h) return 0;
  if (h === tok) return 100;
  if (h.startsWith(tok)) return 90;
  if (words(h).some((w) => w.startsWith(tok))) return 75;
  const at = h.indexOf(tok);
  if (at > 0 && tok.length >= 3) return 50 - Math.min(at, 20);
  return 0;
}

/** Score an item (label, hint, optional keywords) against a query; 0 means hide. */
export function scoreItem(item, q) {
  const toks = words(q);
  if (!toks.length) return 1;
  let total = 0;
  for (const t of toks) {
    const inLabel = tokenScore(item.label, t);
    const inKeys = Math.max(0, ...(item.keywords || []).map((k) => tokenScore(k, t))) * 0.85;
    const inHint = tokenScore(item.hint, t) * 0.3;
    const s = Math.max(inLabel, inKeys, inHint);
    if (s < 20) return 0;
    total += s;
  }
  const full = norm(item.label).includes(norm(q).trim()) ? 10 : 0;
  return total / toks.length + full;
}

/** Items matching q, best first. */
export function rankItems(items, q, limit = 40) {
  return items
    .map((it, i) => ({ it, i, s: scoreItem(it, q) }))
    .filter((x) => x.s > 0)
    .sort((a, b) => b.s - a.s || a.i - b.i)
    .slice(0, limit)
    .map((x) => x.it);
}
