// Pure helpers for the quota editor: quantity maths, usage bars and form <-> ResourceQuota mapping.
// The server (src/api/handlers/quota_edit.rs) is the authority; this only mirrors it for fast feedback.

const SUFFIX = {
  n: 1e-9, u: 1e-6, m: 1e-3, '': 1,
  k: 1e3, K: 1e3, M: 1e6, G: 1e9, T: 1e12, P: 1e15, E: 1e18,
  Ki: 2 ** 10, Mi: 2 ** 20, Gi: 2 ** 30, Ti: 2 ** 40, Pi: 2 ** 50, Ei: 2 ** 60,
};

/** Kubernetes quantity -> number in base units, or NaN when it is not valid / is negative. */
export function parseQty(v) {
  const m = /^(\d+(?:\.\d+)?|\.\d+)([a-zA-Z]*)$/.exec(String(v ?? '').trim());
  if (!m || !(m[2] in SUFFIX)) return NaN;
  return Number(m[1]) * SUFFIX[m[2]];
}

export const FIELDS = [
  { id: 'cpu', label: 'CPU', key: 'limits.cpu', unit: 'cores', kind: 'cpu', hint: 'e.g. 20 or 500m' },
  { id: 'memory', label: 'Memory', key: 'limits.memory', unit: '', kind: 'bytes', hint: 'e.g. 64Gi' },
  { id: 'vms', label: 'VMs', key: 'count/machines.kairon.zyvor.dev', alt: 'count/virtualmachines.kubevirt.io', kind: 'count', hint: 'whole number' },
  { id: 'gpu', label: 'GPUs', key: 'requests.nvidia.com/gpu', kind: 'count', hint: 'whole number' },
  { id: 'storage', label: 'Storage', key: 'requests.storage', kind: 'bytes', hint: 'e.g. 2Ti' },
  { id: 'pvcs', label: 'Volumes (PVCs)', key: 'persistentvolumeclaims', kind: 'count', hint: 'whole number' },
];

/** The ResourceQuota key a field writes: an existing alternate key wins, so editing never forks the count key. */
export function fieldKey(f, hard = {}) {
  return f.alt && f.alt in hard && !(f.key in hard) ? f.alt : f.key;
}

/** Quota `hard` map -> form values (strings; '' means no limit). */
export function formFromHard(hard = {}) {
  const out = {};
  for (const f of FIELDS) out[f.id] = hard[fieldKey(f, hard)] ?? '';
  return out;
}

/** Form values -> new `hard`: edited fields replace theirs, every other key is preserved. */
export function hardFromForm(form, hard = {}) {
  const out = { ...hard };
  for (const f of FIELDS) {
    const key = fieldKey(f, hard);
    const v = String(form[f.id] ?? '').trim();
    if (v === '') delete out[key];
    else out[key] = v;
  }
  return out;
}

/** Field-level problems, mirroring the server's rules. `required` are field ids a tenant quota must keep. */
export function validateForm(form, { required = [] } = {}) {
  const errs = {};
  for (const f of FIELDS) {
    const v = String(form[f.id] ?? '').trim();
    if (v === '') {
      if (required.includes(f.id)) errs[f.id] = 'Required for a tenant project';
      continue;
    }
    const n = parseQty(v);
    if (Number.isNaN(n)) errs[f.id] = /^-/.test(v) ? 'Must not be negative' : 'Not a valid quantity';
    else if (f.kind === 'count' && !Number.isInteger(n)) errs[f.id] = 'Must be a whole number';
  }
  return errs;
}

/** Limits below what is in use: [{id, label, limit, used}]. */
export function belowUsage(form, used = {}, hard = {}) {
  const out = [];
  for (const f of FIELDS) {
    const limit = String(form[f.id] ?? '').trim();
    const u = used[fieldKey(f, hard)];
    if (!limit || u == null) continue;
    const l = parseQty(limit);
    const un = parseQty(u);
    if (!Number.isNaN(l) && !Number.isNaN(un) && l < un) out.push({ id: f.id, label: f.label, limit, used: u });
  }
  return out;
}

/** Usage bars for the quota's limits: [{id, label, used, limit, pct, level}] (level: ok|warn|full). */
export function usageBars(hard = {}, used = {}) {
  const bars = [];
  for (const f of FIELDS) {
    const key = fieldKey(f, hard);
    if (!(key in hard)) continue;
    const limit = parseQty(hard[key]);
    const u = parseQty(used[key] ?? '0');
    const pct = limit > 0 ? Math.min(100, Math.round(((Number.isNaN(u) ? 0 : u) / limit) * 100)) : u > 0 ? 100 : 0;
    bars.push({ id: f.id, label: f.label, used: used[key] ?? '0', limit: hard[key], pct, level: pct >= 100 ? 'full' : pct >= 80 ? 'warn' : 'ok' });
  }
  return bars;
}

/** Container defaults form <-> LimitRange item. */
export const LR_FIELDS = [
  ['defaultRequest', 'cpu', 'Default request · CPU'],
  ['defaultRequest', 'memory', 'Default request · memory'],
  ['default', 'cpu', 'Default limit · CPU'],
  ['default', 'memory', 'Default limit · memory'],
  ['min', 'cpu', 'Minimum · CPU'],
  ['min', 'memory', 'Minimum · memory'],
  ['max', 'cpu', 'Maximum · CPU'],
  ['max', 'memory', 'Maximum · memory'],
];

export function lrFormFromItem(item = {}) {
  const out = {};
  for (const [f, r] of LR_FIELDS) out[`${f}.${r}`] = item[f]?.[r] ?? '';
  return out;
}

export function lrItemFromForm(form, base = {}) {
  const item = { ...base, type: 'Container' };
  for (const f of ['defaultRequest', 'default', 'min', 'max']) {
    const m = { ...(base[f] || {}) };
    for (const r of ['cpu', 'memory']) {
      const v = String(form[`${f}.${r}`] ?? '').trim();
      if (v === '') delete m[r];
      else m[r] = v;
    }
    if (Object.keys(m).length) item[f] = m;
    else delete item[f];
  }
  return item;
}

/** min <= defaultRequest <= default <= max per resource, plus quantity syntax. Returns a list of messages. */
export function validateLrForm(form) {
  const errs = [];
  for (const r of ['cpu', 'memory']) {
    let prev = null;
    for (const f of ['min', 'defaultRequest', 'default', 'max']) {
      const v = String(form[`${f}.${r}`] ?? '').trim();
      if (!v) continue;
      const n = parseQty(v);
      if (Number.isNaN(n)) {
        errs.push(`${f} ${r}: not a valid quantity`);
        continue;
      }
      if (prev && n < prev.n) errs.push(`${r}: ${prev.f} must not exceed ${f}`);
      prev = { f, n };
    }
  }
  return errs;
}

/** Hero numbers for the quotas page: placeholder rows for namespaces without a quota are not quotas. */
export function quotaHero(rows = []) {
  const bare = rows.filter((r) => r.noQuota).length;
  return [
    [rows.length - bare, 'quotas'],
    [bare, 'namespaces without a quota'],
  ];
}
