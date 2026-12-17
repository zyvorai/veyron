// SLA dashboard: how the console words and checks what the server measured. Pure, so vitest covers it.

export const SLA_NOTE =
  'Availability comes only from the Time Machine recording. A stretch with no recorded frame is "no data": it is never counted as up or down, and every number shows its coverage. '
  + 'Machines stopped on purpose (Stopped, Halted, Paused) are left out of both counts. This page does not replace SLOs, which measures the cluster right now.';

export const WINDOWS = ['24h', '7d', '30d'];

const STATUS = {
  met: { label: 'Met', tone: 'ok' },
  at_risk: { label: 'At risk', tone: 'warn' },
  breached: { label: 'Breached', tone: 'err' },
  low_coverage: { label: 'Low coverage', tone: 'info' },
  no_data: { label: 'No data', tone: 'info' },
};
export const statusInfo = (s) => STATUS[s] || { label: s || 'No data', tone: 'info' };

const num = (v) => (v == null || !Number.isFinite(Number(v)) ? null : Number(v));

/** One cell: the figure (or "No data"), the coverage that goes with it, and the verdict. */
export function cellInfo(score) {
  if (!score) return { value: '—', coverage: '', status: statusInfo('no_data') };
  const a = num(score.availabilityPct);
  return {
    value: a == null ? 'No data' : `${a}%`,
    coverage: `${num(score.coveragePct) ?? 0}% covered`,
    status: statusInfo(score.status),
  };
}

export const burnText = (score) => (num(score?.burnRate) == null ? '—' : `${score.burnRate}×`);

export function budgetText(score) {
  const u = num(score?.errorBudgetUsedPct);
  if (u == null) return '—';
  return u > 100 ? `${u}% (overspent)` : `${u}%`;
}

export function downtimeText(score) {
  const down = num(score?.downSeconds);
  if (down == null) return '—';
  const allowed = num(score?.allowedDownSeconds);
  return allowed == null ? duration(down) : `${duration(down)} of ${duration(allowed)} allowed`;
}

export function duration(s) {
  const n = Math.max(0, Math.round(Number(s) || 0));
  if (n < 120) return `${n}s`;
  if (n < 3600) return `${Math.round(n / 60)}m`;
  if (n < 172800) return `${(n / 3600).toFixed(1).replace(/\.0$/, '')}h`;
  return `${Math.round(n / 86400)}d`;
}

/** Rows for a scope table: name, target, one cell per window. */
export function rowsFor(rows) {
  return (rows || []).map((r) => ({
    key: `${r.scope}/${r.namespace || ''}/${r.name}`,
    name: r.namespace ? `${r.namespace}/${r.name}` : r.name,
    target: `${r.targetPct}%`,
    machines: r.machines,
    cells: WINDOWS.map((w) => ({ window: w, ...cellInfo(r.windows?.[w]), score: r.windows?.[w] })),
  }));
}

export function breachRows(report) {
  return (report?.breaches || []).map((b, i) => ({
    key: `${b.scope}/${b.name}/${b.window}/${i}`,
    scope: b.scope,
    name: b.name,
    window: b.window,
    available: num(b.availabilityPct) == null ? '—' : `${b.availabilityPct}%`,
    target: `${b.targetPct}%`,
    coverage: `${b.coveragePct}%`,
    burn: num(b.burnRate) == null ? '—' : `${b.burnRate}×`,
    budget: num(b.errorBudgetUsedPct) == null ? '—' : `${b.errorBudgetUsedPct}%`,
  }));
}

/** The one-line truth about how long the recording is, and the windows it cannot fill. */
export function shortWindows(report) {
  return (report?.windows || []).filter((w) => w.historyLimited).map((w) => w.name);
}

export function coverageLine(w) {
  return `${w.name}: ${w.coveragePct}% covered${w.gapCount ? `, ${w.gapCount} gap${w.gapCount === 1 ? '' : 's'}` : ''}`;
}

const PCT = /^\d{1,3}(\.\d{1,4})?$/;

export function targetError(v) {
  const s = String(v ?? '').trim();
  if (!PCT.test(s)) return 'A percentage such as 99.9';
  const n = Number(s);
  return n > 50 && n < 100 ? null : 'Above 50 and below 100';
}

/** `web=99.95, db=99.99` to an object; throws with the pair that is wrong. */
export function parseTargetPairs(text) {
  const out = {};
  for (const part of String(text || '').split(/[,;]/).map((s) => s.trim()).filter(Boolean)) {
    const i = part.indexOf('=');
    if (i < 1) throw new Error(`"${part}" needs the form NAME=PERCENT`);
    const name = part.slice(0, i).trim();
    const pct = part.slice(i + 1).trim();
    const bad = targetError(pct);
    if (bad) throw new Error(`${name}: ${bad}`);
    out[name] = Number(pct);
  }
  return out;
}

export const pairsText = (m) => Object.entries(m || {}).map(([k, v]) => `${k}=${v}`).join(', ');

export const pairsError = (v) => {
  try {
    parseTargetPairs(v);
    return null;
  } catch (e) {
    return e.message;
  }
};

export function targetsBody(form) {
  return {
    default: Number(String(form.default).trim()),
    groups: parseTargetPairs(form.groups),
    tenants: parseTargetPairs(form.tenants),
  };
}

export function targetsFields(t) {
  return [
    { name: 'default', label: 'Default target (%)', defaultValue: t?.default ?? 99.9, validate: targetError },
    { name: 'groups', label: 'Group targets (NAME=PERCENT, comma-separated)', defaultValue: pairsText(t?.groups), required: false, validate: pairsError },
    { name: 'tenants', label: 'Tenant targets (ID=PERCENT, comma-separated)', defaultValue: pairsText(t?.tenants), required: false, validate: pairsError },
  ];
}
