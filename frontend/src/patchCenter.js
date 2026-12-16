// Patch Center: how the console words and builds what the API returns. Pure, so the vitest suite covers it.

export const PATCH_NOTE =
  'The Patch Center reads which updates are pending inside Linux guests (read-only) and writes a plan: waves, a rollback snapshot first, '
  + 'and a plan hash. It never installs anything. A machine that was never read is Unknown, not up to date.';

export const APPLY_NOTE =
  'Applying a plan is not implemented. Use the plan as a checklist and patch each machine yourself. Not verified on hardware.';

export const UPGRADE_NOTE =
  'Read-only checks before upgrading k3s, Kairon or Veyron. A check that could not read what it needs is Unknown, never Pass. '
  + 'The drain-capacity check reuses the failover headroom logic, which has not been run on a multi-node cluster.';

const PATCH_STATUS = {
  current: { label: 'Up to date', tone: 'ok' },
  updates: { label: 'Updates pending', tone: 'warn' },
  security: { label: 'Security updates', tone: 'err' },
  unknown: { label: 'Unknown', tone: 'warn' },
};
export const patchStatusInfo = (s) => PATCH_STATUS[s] || PATCH_STATUS.unknown;

const CHECK_STATUS = { pass: { label: 'Pass', tone: 'ok' }, fail: { label: 'Fail', tone: 'err' }, unknown: { label: 'Unknown', tone: 'warn' } };
export const checkStatusInfo = (s) => CHECK_STATUS[s] || CHECK_STATUS.unknown;

const VERDICT = {
  go: { label: 'Go', tone: 'ok' },
  'no-go': { label: 'No-go', tone: 'err' },
  incomplete: { label: 'Not a go yet', tone: 'warn' },
};
export const verdictInfo = (v) => VERDICT[v] || VERDICT.incomplete;

const LEFT_OUT = {
  not_found: 'Not found',
  gated: 'Gated',
  unread: 'Needs a check',
  no_snapshot: 'No rollback point',
  current: 'Nothing to patch',
  no_security: 'No security updates',
  security_unknown: 'Security count unknown',
};
export const leftOutLabel = (c) => LEFT_OUT[c] || c;

const DAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

/** `sat, sun` to `['sat', 'sun']`; rejects anything that is not a weekday. */
export function parseDays(text) {
  const out = [];
  for (const raw of String(text || '').split(/[,\s]+/).filter(Boolean)) {
    const d = raw.toLowerCase().slice(0, 3);
    if (!DAYS.includes(d)) throw new Error(`"${raw}" is not a weekday (mon to sun)`);
    if (!out.includes(d)) out.push(d);
  }
  return out;
}

/** The request body for POST /patch-center/plan from the form fields. */
export function planRequest(form) {
  const body = {
    security_only: !!form.securityOnly,
    allow_without_snapshot: !!form.allowWithoutSnapshot,
  };
  const ns = String(form.namespace || '').trim();
  if (ns && ns !== 'all') body.namespace = ns;
  if (String(form.maxConcurrency || '').trim()) {
    const n = Number(form.maxConcurrency);
    if (!Number.isInteger(n) || n < 1 || n > 20) throw new Error('Machines at once must be a whole number from 1 to 20');
    body.max_concurrency = n;
  }
  const start = String(form.windowStart || '').trim();
  if (start) {
    if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(start)) throw new Error('Window start must be HH:MM (24 hour)');
    const minutes = Number(form.windowMinutes);
    if (!Number.isInteger(minutes) || minutes < 15 || minutes > 1440) throw new Error('Window length must be 15 to 1440 minutes');
    body.window = { days: parseDays(form.windowDays), start, duration_minutes: minutes, timezone: String(form.windowTimezone || '').trim() };
  }
  return body;
}

/** The query string for GET /upgrade-check. */
export function upgradeQuery(form) {
  const q = new URLSearchParams();
  q.set('component', form.component || 'k3s');
  const target = String(form.target || '').trim();
  if (target) q.set('target', target);
  const hours = String(form.backupHours || '').trim();
  if (hours) {
    const n = Number(hours);
    if (!Number.isInteger(n) || n < 1 || n > 8760) throw new Error('Backup age must be 1 to 8760 hours');
    q.set('backup_max_age_hours', String(n));
  }
  return q.toString();
}

/** One line above the inventory. */
export function inventoryHeadline(status) {
  const s = status?.summary;
  if (!s) return '';
  return `${s.machines} machine(s): ${s.capable} can be read and planned, ${s.gated} gated; ${s.unknown} unknown, ${s.current} up to date, ${s.updates} with updates, ${s.security} with security updates.`;
}

/** Table rows for the inventory. Gated machines say why; unread ones say they are unknown. */
export function inventoryRows(status) {
  return (status?.machines || []).map((m) => ({
    key: `${m.namespace}/${m.name}`,
    machine: `${m.namespace}/${m.name}`,
    namespace: m.namespace,
    name: m.name,
    phase: m.phase,
    node: m.node || '—',
    family: m.os_family,
    patchable: m.capable,
    state: patchStatusInfo(m.patch_status),
    detail: m.capable ? m.detail : `Gated: ${(m.gated_by || []).join('; ')}`,
    rollback: m.rollback,
  }));
}

/** The plan summary line, plus the hash a reviewer can compare. */
export function planHeadline(plan) {
  if (!plan) return '';
  return `${plan.summary} Plan hash ${String(plan.plan_hash || '').slice(0, 12)}.`;
}

/** Rows for the upgrade pre-check table. `numbers` is shown as compact key=value text. */
export function checkRows(report) {
  return (report?.checks || []).map((c) => ({
    key: c.id,
    title: c.title,
    status: checkStatusInfo(c.status),
    reason: c.reason,
    numbers: numbersText(c.numbers),
  }));
}

export function numbersText(n) {
  if (!n || typeof n !== 'object') return '';
  return Object.entries(n)
    .filter(([, v]) => v !== null && v !== undefined && !(Array.isArray(v) && v.length === 0))
    .map(([k, v]) => `${k.replace(/_/g, ' ')}: ${Array.isArray(v) ? v.join(', ') : typeof v === 'object' ? JSON.stringify(v) : v}`)
    .join('; ');
}
