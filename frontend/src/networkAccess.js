// Pure helpers for the Network access views (no React, no network), so they can be tested.

/** How a VM's QEMU process may reach the network, as the console names it. `inherit` = no policy of its own. */
export const MODES = {
  loopback: { id: 'loopback', label: 'Isolated', tone: 'rose', blurb: 'Nothing leaves the VM, not even to Veyron.' },
  allowlist: { id: 'allowlist', label: 'Allow-list', tone: 'sky', blurb: 'Only the listed destinations are reachable.' },
  audit: { id: 'audit', label: 'Learning', tone: 'amber', blurb: 'Everything is allowed and recorded.' },
  open: { id: 'open', label: 'Open', tone: 'danger', blurb: 'No restrictions.' },
  inherit: { id: 'inherit', label: 'Node default', tone: 'gray', blurb: 'Follows the node’s default policy.' },
};

export const MODE_ORDER = ['loopback', 'allowlist', 'audit', 'open'];

export function modeInfo(mode) {
  return MODES[mode] || MODES.inherit;
}

/** `10.0.0.0/8 · tcp/5151`, `0.0.0.0/0 · udp/53`, `192.168.0.0/16 · all ports`. */
export function ruleLabel(r) {
  if (!r) return '';
  const where = r.port ? `${r.proto && r.proto !== 'any' ? r.proto : 'tcp'}/${r.port}` : 'all ports';
  return `${r.cidr} · ${where}`;
}

export function ruleKey(r) {
  return `${r.cidr}|${r.proto || 'any'}|${r.port ?? ''}`;
}

export const sameRule = (a, b) => ruleKey(a) === ruleKey(b);

/** Add `rule` unless an identical one is present; remove it if it is (the chip toggle). */
export function toggleRule(rules, rule) {
  const list = rules || [];
  return list.some((r) => sameRule(r, rule)) ? list.filter((r) => !sameRule(r, rule)) : [...list, rule];
}

/** The preset a policy is exactly equal to (same mode and the same rules, notes ignored), if any. */
export function matchPreset(policy, presets) {
  if (!policy) return null;
  const keys = (rules) => (rules || []).map(ruleKey).sort().join(',');
  return (presets || []).find((p) => p.mode === policy.mode && keys(p.rules) === keys(policy.rules)) || null;
}

/** Parse "host", "host:port" or "host:port/udp" typed into the explain box. */
export function parseTarget(text) {
  const m = String(text || '')
    .trim()
    .match(/^([A-Za-z0-9._-]+)(?::(\d{1,5}))?(?:\/(tcp|udp))?$/);
  if (!m) return null;
  const port = m[2] ? Number(m[2]) : 443;
  if (port < 1 || port > 65535) return null;
  return { host: m[1], port, proto: m[3] || 'tcp' };
}

/** Split the node's observed list into refused flows and audit-mode "would be refused" flows. */
export function summarizeFlows(flows) {
  const list = Array.isArray(flows) ? flows : [];
  const blocked = list.filter((f) => !f.audit);
  const wouldBlock = list.filter((f) => f.audit);
  const sum = (a) => a.reduce((n, f) => n + (f.packets || 0), 0);
  return { blocked, wouldBlock, blockedPackets: sum(blocked), wouldBlockPackets: sum(wouldBlock) };
}

export function flowLabel(f) {
  return `${f.dst}${f.port ? `:${f.port}` : ''}${f.proto && f.proto !== 'any' ? `/${f.proto}` : ''}`;
}

/** Body for PUT /vms/:ns/:name/egress. A preset alone, or a full replacement from rules. */
export function putBody({ preset, mode, rules, expiresIn } = {}) {
  const body = {};
  if (preset) body.preset = preset;
  if (mode) body.mode = mode;
  if (rules && (!preset || rules.length)) body.rules = rules.map(({ cidr, proto, port, note }) => ({ cidr, proto: proto || 'any', ...(port ? { port } : {}), ...(note ? { note } : {}) }));
  if (expiresIn) body.expires_in = expiresIn;
  return body;
}

export const DURATIONS = [
  { id: '30m', label: '30 minutes' },
  { id: '1h', label: '1 hour' },
  { id: '4h', label: '4 hours' },
  { id: '1d', label: '1 day' },
];

/** "59m 12s", "2h 05m", or "ending…" once the time is up. */
export function formatRemaining(ms) {
  if (!Number.isFinite(ms) || ms <= 0) return 'ending…';
  const s = Math.floor(ms / 1000);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (h > 0) return `${h}h ${String(m).padStart(2, '0')}m`;
  return `${m}m ${String(s % 60).padStart(2, '0')}s`;
}

/** 1 → just started, 0 → time is up. */
export function remainingFraction(createdAt, expiresAt, now = Date.now()) {
  const start = Date.parse(createdAt);
  const end = Date.parse(expiresAt);
  if (!Number.isFinite(start) || !Number.isFinite(end) || end <= start) return 0;
  return Math.max(0, Math.min(1, (end - now) / (end - start)));
}

/** Heat level of a fleet tile: 0 quiet … 3 loud, from refused-flow count. */
export function heatLevel(blocked) {
  if (!blocked) return 0;
  if (blocked < 3) return 1;
  if (blocked < 10) return 2;
  return 3;
}

/** Fleet tiles filtered by mode / problem chips and a text query. */
export function filterTiles(items, { mode = 'all', only = '', query = '' } = {}) {
  const q = query.trim().toLowerCase();
  return (items || []).filter((i) => {
    if (mode !== 'all' && i.mode !== mode) return false;
    if (only === 'blocked' && !(i.blocked > 0)) return false;
    if (only === 'noagent' && !(i.running && i.agent_connected === false)) return false;
    if (only === 'running' && !i.running) return false;
    if (q && !`${i.namespace}/${i.name}`.toLowerCase().includes(q)) return false;
    return true;
  });
}

export const tileKey = (i) => `${i.namespace}/${i.name}`;

/**
 * The VMs a bulk change would touch: only those explicitly picked that still exist. `hidden` are
 * picked VMs the search box or filter chips currently hide. An empty pick is never "everything".
 */
export function bulkSelection(items, shown, picked) {
  const targets = (items || []).filter((i) => picked.has(tileKey(i)));
  const visible = new Set((shown || []).map(tileKey));
  return { targets, hidden: targets.filter((i) => !visible.has(tileKey(i))) };
}

/** What a preview was made for; any difference means it no longer describes the change. */
export function planSignature(targets, preset, duration) {
  return JSON.stringify([preset, duration, targets.map((i) => `${tileKey(i)}:${i.mode}`).sort()]);
}

/** What the server said it would do, order-independent, to compare two dry runs. */
export function planFingerprint(results) {
  return JSON.stringify((results || []).map((r) => JSON.stringify([tileKey(r), r.from, r.to, r.rules, !!r.unchanged, r.error || ''])).sort());
}

/** Counts for the filter chips. */
export function tallies(items) {
  const list = items || [];
  const byMode = {};
  for (const i of list) byMode[i.mode] = (byMode[i.mode] || 0) + 1;
  return {
    total: list.length,
    byMode,
    blocked: list.filter((i) => i.blocked > 0).length,
    noAgent: list.filter((i) => i.running && i.agent_connected === false).length,
    running: list.filter((i) => i.running).length,
  };
}

/** Ease a number toward a target (used by count-up animations); pure so it can be tested. */
export function easeCount(from, to, t) {
  const p = Math.max(0, Math.min(1, t));
  const eased = 1 - (1 - p) ** 3;
  return Math.round(from + (to - from) * eased);
}

/** Position `i` of `n` destinations along the right edge of the flow diagram (SVG y). */
export function lane(i, n, top = 36, bottom = 204) {
  if (n <= 1) return (top + bottom) / 2;
  return top + ((bottom - top) * i) / (n - 1);
}

/**
 * The line under the flow diagram. It counts what the policy and the node report, not what fits in
 * the picture: allow rules (the same number as the Allowed destinations header), refused flows
 * (distinct address and port pairs the node has seen refused, as in the banner) and, in learning
 * mode, flows that would have been refused. `drawn` is how many destinations the picture shows.
 */
export function flowCaption(policy, flows, drawn) {
  const seen = summarizeFlows(flows);
  const rules = policy?.rules?.length || 0;
  const n = (c, one, many) => `${c} ${c === 1 ? one : many}`;
  const total = rules + seen.blocked.length + seen.wouldBlock.length;
  const parts = [n(rules, 'allow rule', 'allow rules'), n(seen.blocked.length, 'refused flow', 'refused flows'), `${seen.wouldBlock.length} learning`];
  return `${parts.join(' · ')}${total > drawn ? ` · picture shows ${drawn} of ${total}` : ''}`;
}

/** Destinations to draw: allowed rules first, then refused flows, capped so the diagram stays legible. */
export function diagramNodes(policy, flows, cap = 6) {
  const rules = (policy?.rules || []).slice(0, Math.max(0, cap - 2)).map((r) => ({ kind: 'allowed', label: r.note || r.cidr, sub: ruleLabel(r) }));
  const seen = summarizeFlows(flows);
  const refused = seen.blocked.slice(0, 3).map((f) => ({ kind: 'blocked', label: flowLabel(f), sub: `${f.packets} pkt` }));
  const audit = seen.wouldBlock.slice(0, 3).map((f) => ({ kind: 'learning', label: flowLabel(f), sub: `${f.packets} pkt` }));
  const nodes = [...rules, ...refused, ...audit];
  if (policy?.mode === 'open' && !nodes.length) nodes.push({ kind: 'allowed', label: 'anywhere', sub: 'no restrictions' });
  return nodes.slice(0, cap);
}

/* ——— suggest rules from observed traffic ——————————————————————————————— */

/** Rules shorter than this prefix (wider than a /16) are flagged and need an explicit tick. */
export const WIDE_PREFIX = 16;

/** Prefix length of `a.b.c.d/n` (a bare address is a /32); NaN when it is not an IPv4 CIDR. */
export function cidrPrefix(cidr) {
  const m = String(cidr || '').trim().match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})(?:\/(\d{1,2}))?$/);
  if (!m) return NaN;
  const n = m[5] === undefined ? 32 : Number(m[5]);
  return n >= 0 && n <= 32 && m.slice(1, 5).every((o) => Number(o) <= 255) ? n : NaN;
}

/** Wider than a /16 (including 0.0.0.0/0). An unparseable CIDR counts as wide: never silently pass it. */
export function isWideRule(rule) {
  const n = cidrPrefix(rule?.cidr);
  return !Number.isFinite(n) || n < WIDE_PREFIX;
}

const isLoopback = (rule) => /^127\./.test(String(rule?.cidr || ''));

/**
 * Turn the node's suggested rules into reviewable rows. Loopback rules and rules the policy already
 * has (or the platform rules, which a lock-down always adds) are left out. `wide` rows start unticked
 * and need an explicit tick; the rest start ticked. `seen` is what was observed for the destination.
 */
export function suggestionRows(suggested, currentRules, platformRules, flows) {
  const have = new Set([...(currentRules || []), ...(platformRules || [])].map(ruleKey));
  const seenFlows = Array.isArray(flows) ? flows : [];
  const out = [];
  const used = new Set();
  for (const r of suggested || []) {
    const key = ruleKey(r);
    if (!r?.cidr || isLoopback(r) || have.has(key) || used.has(key)) continue;
    used.add(key);
    const hits = seenFlows.filter((f) => inCidr(f.dst, r.cidr) && (!r.port || f.port === r.port));
    const packets = hits.reduce((n, f) => n + (f.packets || 0), 0);
    out.push({
      key,
      rule: { cidr: r.cidr, proto: r.proto || 'any', ...(r.port ? { port: r.port } : {}) },
      note: r.note || (hits.length ? `seen: ${hits.slice(0, 3).map(flowLabel).join(', ')}` : 'suggested from observed traffic'),
      wide: isWideRule(r),
      packets,
      flows: hits.length,
    });
  }
  return out;
}

function ipNum(ip) {
  const p = String(ip || '').split('.').map(Number);
  if (p.length !== 4 || p.some((o) => !(o >= 0 && o <= 255))) return NaN;
  return ((p[0] << 24) | (p[1] << 16) | (p[2] << 8) | p[3]) >>> 0;
}

/** Is the IPv4 address inside the CIDR? */
export function inCidr(ip, cidr) {
  const n = cidrPrefix(cidr);
  const a = ipNum(ip);
  const b = ipNum(String(cidr).split('/')[0]);
  if (!Number.isFinite(n) || Number.isNaN(a) || Number.isNaN(b)) return false;
  if (n === 0) return true;
  const mask = (0xffffffff << (32 - n)) >>> 0;
  return ((a & mask) >>> 0) === ((b & mask) >>> 0);
}

/** Initial tick state: everything except wide rules. */
export function initialPicks(rows) {
  return Object.fromEntries(rows.map((r) => [r.key, !r.wide]));
}

/** The rows the user ticked, with their (possibly edited) note applied. */
export function chosenRules(rows, picks, notes) {
  return rows
    .filter((r) => picks[r.key])
    .map((r) => ({ ...r.rule, note: ((notes || {})[r.key] ?? r.note ?? '').trim() }));
}

/**
 * What applying would do to the policy: the final mode and rules (current rules, then the platform
 * rules a lock-down needs, then the ticked suggestions), and the diff against the current policy.
 * `modeChange` is set when the mode is not already an allow-list: the UI must say so.
 */
export function planSuggestion(policy, platformRules, chosen) {
  const current = policy?.rules || [];
  const rules = [...current];
  const added = [];
  const platformAdded = [];
  for (const r of platformRules || []) {
    if (!rules.some((x) => ruleKey(x) === ruleKey(r))) {
      rules.push(r);
      platformAdded.push(r);
    }
  }
  for (const r of chosen) {
    if (!rules.some((x) => ruleKey(x) === ruleKey(r))) {
      rules.push(r);
      added.push(r);
    }
  }
  const from = policy?.mode || 'inherit';
  return { mode: 'allowlist', rules, added, platformAdded, kept: current.length, modeChange: from === 'allowlist' ? null : { from, to: 'allowlist' } };
}

/** Why applying is pointless (nothing would change), or ''. Wide rules need no extra gate: they start unticked, so ticking is the explicit act. */
export function suggestionBlocker(plan) {
  if (!plan.added.length && !plan.platformAdded.length && !plan.modeChange) return 'Nothing is ticked, so there is nothing to apply.';
  return '';
}

/** What a rule allows and what would stop working without it, in plain words. */
export function ruleImpact(row) {
  const r = row.rule;
  const where = r.port ? `${r.proto && r.proto !== 'any' ? r.proto : 'tcp'} port ${r.port}` : 'every port';
  const n = cidrPrefix(r.cidr);
  const size = Number.isFinite(n) && n < 32 ? ` (${(2 ** (32 - n)).toLocaleString('en-US')} addresses)` : '';
  const seen = row.flows ? `The VM tried to reach this ${row.flows} time${row.flows === 1 ? '' : 's'} (${row.packets} packets).` : 'No matching flow was seen.';
  return {
    allows: `Lets the VM reach ${r.cidr}${size} on ${where}.`,
    ifUnticked: `${seen} Left out, those connections stay refused.`,
  };
}

/**
 * The sentence shown when the node cannot give egress suggestions. A VM that started before the egress hook existed has
 * no policy maps on its node, and the node says so in its own words (an eBPF map that is not pinned).
 * @param {{status?: number}|null} e the error from the suggest call
 * @param {string} detail the error text
 */
export function suggestError(e, detail) {
  if (e?.status === 409) return 'The VM is not running, so there is no traffic to learn from.';
  if (/ebpf map is not pinned|not pinned at/i.test(detail || ''))
    return 'This VM started before network access was enforced on its node, so there is no traffic record to learn from. Restart the VM, then try again.';
  return `Could not reach the node relay: ${detail}`;
}
