// Pure helpers for the Change approvals and Maintenance windows pages.

export const CHANGE_NOTE =
  'Not verified on hardware: tested against a fake cluster only. A different Admin must approve; two people sharing one API key look like one caller.';
export const WINDOW_NOTE =
  'Not verified on hardware: tested against a fake cluster only. Advisory (the default) never refuses anything; enforce makes stop, delete, migrate, restore and fence answer 409 outside a window.';

const STATUS = {
  pending: ['Waiting for approval', 'warn'],
  approved: ['Approved, not run', 'info'],
  rejected: ['Rejected', 'err'],
  cancelled: ['Cancelled', 'info'],
  expired: ['Expired', 'warn'],
  executing: ['Running', 'warn'],
  executed: ['Done', 'ok'],
  failed: ['Failed', 'err'],
};

export function statusInfo(status) {
  const [label, tone] = STATUS[status] || [status || 'Unknown', 'info'];
  return { label, tone };
}

/** Whether the signed-in user may approve or reject: Admin, and not the person who filed it. */
export function decideState(req, me, admin) {
  if (!req || req.status !== 'pending') return { ok: false, why: 'Only a pending request can be decided.' };
  if (!admin) return { ok: false, why: 'Only an admin can approve or reject.' };
  if (me && req.requestedBy === me) return { ok: false, why: 'You filed this; a different admin must decide.' };
  return { ok: true, why: '' };
}

export const canExecute = (req, admin) => Boolean(admin && req && req.status === 'approved');
export const canCancel = (req, me, admin) => Boolean(req && ['pending', 'approved'].includes(req.status) && (admin || (me && req.requestedBy === me)));

export const ACTION_OPTIONS = [
  { value: 'vm.stop', label: 'Stop a machine' },
  { value: 'vm.delete', label: 'Delete a machine' },
  { value: 'vm.migrate', label: 'Migrate a machine' },
];

const trimmed = (v) => String(v ?? '').trim();
const dnsLike = /^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$/;

export function changeFields(machines = []) {
  return [
    { name: 'action', label: 'What', defaultValue: 'vm.stop', options: ACTION_OPTIONS },
    {
      name: 'machine',
      label: 'Machine (namespace/name)',
      placeholder: machines[0] || 'prod/db1',
      validate: (v) => {
        const [ns, name, extra] = trimmed(v).split('/');
        return ns && name && !extra && dnsLike.test(ns) && dnsLike.test(name) ? null : 'Use namespace/name, such as prod/db1';
      },
    },
    { name: 'reason', label: 'Why (the approver reads this)', validate: (v) => (trimmed(v).length >= 3 ? null : 'Say why') },
    { name: 'target_node', label: 'Migrate to node (optional)', required: false },
    { name: 'planned_start', label: 'Planned start, RFC 3339 (optional)', placeholder: '2026-02-01T22:00:00+05:30', required: false, validate: planValidate },
    { name: 'planned_end', label: 'Planned end (needed with a start)', required: false, validate: planValidate },
    { name: 'expiry_hours', label: 'Expires after (hours, default 72)', defaultValue: '72', required: false, validate: expiryValidate },
  ];
}

function planValidate(v) {
  const t = trimmed(v);
  return !t || !Number.isNaN(Date.parse(t)) ? null : 'Use an RFC 3339 time, such as 2026-02-01T22:00:00+05:30';
}

function expiryValidate(v) {
  const t = trimmed(v);
  if (!t) return null;
  const n = Number(t);
  return Number.isInteger(n) && n >= 1 && n <= 720 ? null : 'A whole number of hours, 1 to 720';
}

export function changeBody(form) {
  const [namespace, name] = trimmed(form.machine).split('/');
  const body = { action: form.action, namespace, name, reason: trimmed(form.reason) };
  if (form.action === 'vm.migrate' && trimmed(form.target_node)) body.targetNode = trimmed(form.target_node);
  const s = trimmed(form.planned_start);
  const e = trimmed(form.planned_end);
  if (s || e) {
    body.plannedStart = s;
    body.plannedEnd = e;
  }
  const h = trimmed(form.expiry_hours);
  if (h) body.expiryHours = Number(h);
  return body;
}

export const executeConfirmText = (id) => `EXECUTE ${id}`;

export function executeFields(id) {
  const want = executeConfirmText(id);
  return [
    {
      name: 'confirm',
      label: `Type ${want} to confirm`,
      placeholder: want,
      validate: (v) => (trimmed(v) === want ? null : `Type exactly: ${want}`),
    },
  ];
}

export const executeBody = (form) => ({ dryRun: false, confirm: trimmed(form.confirm) });

export const rejectFields = () => [
  { name: 'comment', label: 'Why you reject it', validate: (v) => (trimmed(v).length >= 3 ? null : 'Say why') },
];
export const approveFields = () => [{ name: 'comment', label: 'Comment (optional)', required: false }];

/** One line per failed re-check, for the dialog and the toast. */
export function failedChecks(report) {
  return (report?.checks || []).filter((c) => !c.ok).map((c) => c.detail);
}

export function actionLabel(action) {
  return ACTION_OPTIONS.find((o) => o.value === action)?.label || action;
}

/** The server answers 409 CHANGE_RECHECK_FAILED or OUTSIDE_MAINTENANCE_WINDOW when a re-check fails. */
export const isRefused = (e) => e?.status === 409 && /not executed|maintenance window|changed|approved/i.test(e?.message || '');

// ---------- Maintenance windows ----------

export const DAY_NAMES = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

export function browserZone() {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  } catch {
    return 'UTC';
  }
}

const csv = (v) => trimmed(v).split(',').map((s) => s.trim()).filter(Boolean);

export function windowFields() {
  return [
    {
      name: 'name',
      label: 'Name',
      placeholder: 'sat-night',
      validate: (v) => (/^[a-z0-9]([a-z0-9.-]{0,38}[a-z0-9])?$/.test(trimmed(v)) ? null : 'Lowercase letters, digits, - and . (1 to 40)'),
    },
    {
      name: 'kind',
      label: 'Kind',
      defaultValue: 'recurring',
      options: [
        { value: 'recurring', label: 'Recurring (weekly)' },
        { value: 'oneoff', label: 'One-off' },
      ],
    },
    { name: 'timezone', label: 'Time zone (IANA name)', defaultValue: browserZone(), validate: (v) => (/^[A-Za-z_]+(\/[A-Za-z0-9_+-]+)*$/.test(trimmed(v)) ? null : 'Such as Asia/Kolkata or UTC') },
    { name: 'days', label: 'Recurring: days (mon,tue,...; empty for every day)', required: false, validate: daysValidate },
    { name: 'start_time', label: 'Recurring: start HH:MM', defaultValue: '22:00', required: false, validate: (v) => (!trimmed(v) || /^([01]\d|2[0-3]):[0-5]\d$/.test(trimmed(v)) ? null : 'HH:MM, such as 22:00') },
    { name: 'duration_minutes', label: 'Recurring: minutes open', defaultValue: '120', required: false, validate: (v) => (!trimmed(v) || (Number.isInteger(Number(trimmed(v))) && Number(trimmed(v)) >= 1 && Number(trimmed(v)) <= 10080) ? null : '1 to 10080') },
    { name: 'starts_at', label: 'One-off: starts (2026-02-01T22:00 in the zone)', required: false },
    { name: 'ends_at', label: 'One-off: ends', required: false },
    { name: 'namespaces', label: 'Only machines in namespaces (comma separated, empty for all)', required: false },
    { name: 'labels', label: 'Only machines with labels (k=v,k=v)', required: false, validate: labelsValidate },
    { name: 'nodes', label: 'Only machines on nodes (comma separated)', required: false },
    { name: 'description', label: 'Description', required: false },
  ];
}

function daysValidate(v) {
  const bad = csv(v).map((d) => d.toLowerCase()).find((d) => !DAY_NAMES.includes(d));
  return bad ? `'${bad}' is not a weekday; use mon,tue,wed,thu,fri,sat,sun` : null;
}

function labelsValidate(v) {
  const bad = csv(v).find((p) => !/^[^=\s]+=[^=\s]*$/.test(p));
  return bad ? `'${bad}' must be key=value` : null;
}

export function windowBody(form) {
  const labels = {};
  for (const p of csv(form.labels)) {
    const [k, v] = p.split('=');
    labels[k] = v ?? '';
  }
  const body = {
    name: trimmed(form.name),
    kind: form.kind,
    timezone: trimmed(form.timezone) || 'UTC',
    description: trimmed(form.description),
    scope: { namespaces: csv(form.namespaces), labels, nodes: csv(form.nodes) },
  };
  if (form.kind === 'oneoff') {
    body.startsAt = trimmed(form.starts_at);
    body.endsAt = trimmed(form.ends_at);
  } else {
    body.days = csv(form.days).map((d) => d.toLowerCase());
    body.startTime = trimmed(form.start_time);
    body.durationMinutes = Number(trimmed(form.duration_minutes));
  }
  return body;
}

export function scopeText(scope) {
  const parts = [];
  if (scope?.namespaces?.length) parts.push(`namespaces ${scope.namespaces.join(', ')}`);
  if (scope?.nodes?.length) parts.push(`nodes ${scope.nodes.join(', ')}`);
  for (const [k, v] of Object.entries(scope?.labels || {})) parts.push(v ? `${k}=${v}` : k);
  return parts.length ? parts.join('; ') : 'Everything';
}

export function whenText(w) {
  if (w.kind === 'oneoff') return `${w.startsAt} to ${w.endsAt}`;
  const days = !w.days?.length || w.days.length === 7 ? 'every day' : w.days.join(', ');
  const h = Math.floor(w.durationMinutes / 60);
  const m = w.durationMinutes % 60;
  const dur = `${h ? `${h}h` : ''}${m ? `${m}m` : ''}` || '0m';
  return `${days} at ${w.startTime} (${w.timezone}) for ${dur}`;
}

/** Rows for the calendar-ish list: open windows first, then by next opening; ones that never open last. */
export function calendarRows(rows) {
  const key = (r) => (r.openNow ? 0 : r.next ? 1 : 2);
  const at = (r) => Date.parse(r.next?.startsAt || '') || Infinity;
  return [...(rows || [])].sort((a, b) => key(a) - key(b) || at(a) - at(b) || a.window.name.localeCompare(b.window.name));
}

/** Groups the rows that have a next opening by local calendar day, for day headings. */
export function groupByDay(rows, locale) {
  const out = [];
  for (const r of rows.filter((x) => x.next && !x.openNow)) {
    const d = new Date(r.next.startsAt);
    const label = Number.isNaN(d.getTime()) ? r.next.startsAt : d.toLocaleDateString(locale, { weekday: 'long', month: 'short', day: 'numeric' });
    const last = out[out.length - 1];
    if (last && last.label === label) last.rows.push(r);
    else out.push({ label, rows: [r] });
  }
  return out;
}

export function modeInfo(mode) {
  return mode === 'enforce'
    ? { label: 'Enforce', tone: 'warn', text: 'Stop, delete, migrate, restore and fence answer 409 outside a covering window.' }
    : { label: 'Advisory', tone: 'info', text: 'Nothing is refused. A call outside a window only carries a warning.' };
}

export const policyConfirmText = (mode) => (mode === 'enforce' ? 'ENFORCE' : 'ADVISORY');

export function policyFields(mode) {
  const want = policyConfirmText(mode);
  return [
    {
      name: 'confirm',
      label: `Type ${want} to confirm`,
      placeholder: want,
      validate: (v) => (trimmed(v) === want ? null : `Type exactly: ${want}`),
    },
  ];
}

/** The editable fields of a stored window, for a PUT that changes one of them. */
export function windowToInput(w, enabled = w.enabled) {
  const base = { name: w.name, description: w.description || '', kind: w.kind, enabled, timezone: w.timezone, scope: w.scope || {} };
  return w.kind === 'oneoff'
    ? { ...base, startsAt: w.startsAt, endsAt: w.endsAt }
    : { ...base, days: w.days, startTime: w.startTime, durationMinutes: w.durationMinutes };
}
