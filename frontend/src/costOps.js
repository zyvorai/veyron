// Pure helpers for the budget, chargeback and waste parts of the Costs page.

export const GROUPS = [
  ['namespace', 'Namespace'],
  ['tenant', 'Tenant'],
  ['label', 'Machine label'],
];

export const SCOPES = [
  ['all', 'Everything'],
  ['namespace', 'Namespace'],
  ['label', 'Machine label'],
  ['tenant', 'Tenant'],
];

/** `group_by` query value, or an error string when a label key is missing. */
export function groupBy(kind, key) {
  if (kind !== 'label') return { value: kind };
  const k = String(key || '').trim();
  return k ? { value: `label:${k}` } : { error: 'Enter the label key to group by, for example team.' };
}

/** `80, 100` -> [80, 100]. Empty means "use the server default". */
export function parseThresholds(text) {
  const parts = String(text || '').split(/[,\s]+/).filter(Boolean);
  const values = parts.map(Number);
  if (values.some((v) => !Number.isFinite(v) || v <= 0 || v > 200)) {
    return { error: 'Thresholds are percentages above 0 and at most 200, like 50, 80, 100.' };
  }
  return { values: [...new Set(values)].sort((a, b) => a - b) };
}

/** The scope text the API stores, or an error. `value` is name, `key=value` or tenant id. */
export function scopeText(type, value) {
  const v = String(value || '').trim();
  if (type === 'all') return { value: 'all' };
  if (!v) return { error: 'Enter what the budget covers.' };
  if (type === 'label' && !/^[^=\s]+=[^=\s]+$/.test(v)) return { error: 'A label scope looks like team=red.' };
  return { value: `${type}:${v}` };
}

/** POST body, or `{ error }` naming the first bad field. */
export function budgetBody({ name, type, value, limit, thresholds }) {
  const n = String(name || '').trim();
  if (!/^[a-z0-9]([-a-z0-9]*[a-z0-9])?$/.test(n)) return { error: 'Budget name: lowercase letters, digits and dashes.' };
  const monthly = Number(limit);
  if (!(monthly > 0)) return { error: 'Monthly limit must be more than zero.' };
  const scope = scopeText(type, value);
  if (scope.error) return scope;
  const t = parseThresholds(thresholds);
  if (t.error) return t;
  return { body: { name: n, scope: scope.value, monthly_limit: monthly, ...(t.values.length ? { thresholds: t.values } : {}) } };
}

export const KIND_LABEL = {
  idle_vm: 'Idle machine',
  oversized_cpu: 'Too many vCPUs',
  oversized_memory: 'Too much memory',
  orphaned_volume: 'Orphaned volume',
};

export function findingRows(findings, fmtMoney) {
  return (findings || []).map((f, i) => ({
    id: `${f.kind}/${f.namespace}/${f.name}/${i}`,
    kind: KIND_LABEL[f.kind] || f.kind,
    name: f.name,
    ns: f.namespace,
    now: f.current || '—',
    suggested: f.suggested || '—',
    saves: fmtMoney(f.monthly_savings),
    confidence: f.confidence || '—',
    basis: f.basis || '',
  }));
}

export function chargebackRows(report, fmtMoney) {
  return ((report && report.lines) || []).map((l) => ({
    id: l.group,
    group: l.group,
    machines: `${l.running} of ${l.machines} running`,
    cpu: fmtMoney(l.cpu_cost),
    memory: fmtMoney(l.memory_cost),
    storage: fmtMoney(l.storage_cost),
    total: fmtMoney(l.total_cost),
    share: `${l.share_percent}%`,
  }));
}

/** Words for when idle and oversized machines cannot be judged; null when they can. */
export function utilisationNotice(u) {
  if (!u || u.available !== false) return null;
  return `Idle and oversized machines are not listed. ${u.reason || 'No utilisation source is available.'}`;
}

export function thresholdsText(b) {
  const alerted = new Set((b.alerted_this_month || []).map(Number));
  return (b.thresholds || [])
    .map((t) => (alerted.has(Number(t)) ? `${t}% (alerted)` : `${t}%`))
    .join(', ');
}

export function scopeLabel(scope) {
  const s = String(scope || '');
  return s === 'all' ? 'Everything' : s.replace(':', ': ');
}
