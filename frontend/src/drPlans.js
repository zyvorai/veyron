// DR plans: how the console builds, words and checks them. Pure, so the vitest suite covers it.

export const DR_NOTE =
  'A DR plan names the machines to recover, how much data you accept losing (RPO) and how long you accept being down (RTO), '
  + 'and the order to bring them back. Veyron checks the plan against real backups, schedules and restore tests; '
  + 'it never runs a failover or failback itself.';

export const RUNBOOK_NOTE =
  'Plan-only: Veyron writes this checklist from the plan and does not run failover or failback. A person does every step.';

export const MEASURED_NOTE =
  'The measured time is the real time from asking Kairon to restore the newest backup until the throwaway copy was ready (restore plus start). '
  + 'It leaves out creating the empty copy and any time a person would take. It is one measurement on this cluster, not a guarantee.';

const NAME = /^[a-z0-9]([a-z0-9.-]{0,38}[a-z0-9])?$/;
export const nameError = (v) => (NAME.test(String(v).trim()) ? null : 'Use 1-40 lowercase letters, digits, "-" or ".", not at the ends');
const DNS = /^[a-z0-9]([a-z0-9.-]{0,61}[a-z0-9])?$/;
const nsError = (v) => (DNS.test(String(v).trim()) && String(v).trim() !== 'all' ? null : 'One namespace, such as prod');
const minutesError = (v) => (/^\d+$/.test(String(v).trim()) && Number(v) >= 1 && Number(v) <= 525600 ? null : '1 to 525600 minutes');

export const splitList = (v) => String(v || '').split(',').map((s) => s.trim()).filter(Boolean);
const splitSemi = (v) => String(v || '').split(';').map((s) => s.trim()).filter(Boolean);

export function parseSelector(text) {
  const out = {};
  for (const part of splitList(text)) {
    const [k, ...rest] = part.split('=');
    out[k.trim()] = rest.join('=').trim();
  }
  return out;
}
export const selectorText = (sel) => Object.entries(sel || {}).map(([k, v]) => `${k}=${v}`).join(', ');

/** `db=db-1,db-2; web=web-1` to tiers (checks and timeouts are added by `tiersFrom`). */
export function parseTiers(text) {
  return splitSemi(text).map((part) => {
    const i = part.indexOf('=');
    if (i < 1) throw new Error(`Tier "${part}" needs the form NAME=machine,machine`);
    return { name: part.slice(0, i).trim(), machines: splitList(part.slice(i + 1)) };
  });
}

/** `db=Run the query; web=Open the home page` to [name, text] pairs. */
export function parseChecks(text) {
  return splitSemi(text).map((part) => {
    const i = part.indexOf('=');
    if (i < 1) throw new Error(`Check "${part}" needs the form TIER=text`);
    return [part.slice(0, i).trim(), part.slice(i + 1).trim()];
  });
}

export const tiersError = (v) => {
  try {
    const t = parseTiers(v);
    return t.every((x) => x.machines.length > 0) ? null : 'Each tier needs at least one machine';
  } catch (e) {
    return e.message;
  }
};

/** Tiers from the two text fields, keeping the wait and timeout of tiers that already exist. */
export function tiersFrom(tiersText, checksText, previous = []) {
  const keep = Object.fromEntries((previous || []).map((t) => [t.name, t]));
  const tiers = parseTiers(tiersText).map((t) => ({
    ...t,
    waitReady: keep[t.name]?.waitReady ?? true,
    timeoutSeconds: keep[t.name]?.timeoutSeconds ?? 600,
    postChecks: [],
  }));
  for (const [tier, text] of parseChecks(checksText)) {
    const t = tiers.find((x) => x.name === tier);
    if (!t) throw new Error(`Check for "${tier}", but there is no tier of that name`);
    t.postChecks.push(text);
  }
  return tiers;
}

export const tiersText = (tiers) => (tiers || []).map((t) => `${t.name}=${(t.machines || []).join(',')}`).join('; ');
export const checksText = (tiers) => (tiers || []).flatMap((t) => (t.postChecks || []).map((c) => `${t.name}=${c}`)).join('; ');

export function planFields(d = {}) {
  return [
    { name: 'name', label: 'Plan name', defaultValue: d.name, validate: nameError },
    { name: 'namespace', label: 'Namespace of the machines', defaultValue: d.namespace, validate: nsError },
    { name: 'selector', label: 'Label selector (optional, e.g. tier=web, env=prod)', defaultValue: d.selector, required: false },
    { name: 'names', label: 'Machine names (optional, comma-separated)', defaultValue: d.names, required: false },
    { name: 'rpoMinutes', label: 'RPO in minutes: the newest backup must be younger than this', defaultValue: d.rpoMinutes, validate: minutesError },
    { name: 'rtoMinutes', label: 'RTO in minutes: the longest you accept being down', defaultValue: d.rtoMinutes, validate: minutesError },
    { name: 'restoreTestDays', label: 'A restore test counts for this many days (1 to 365)', defaultValue: d.restoreTestDays || 30, validate: (v) => (/^\d+$/.test(String(v)) && v >= 1 && v <= 365 ? null : '1 to 365') },
    { name: 'backupSchedule', label: 'Backup schedule that must cover them (optional)', defaultValue: d.backupSchedule, required: false },
    { name: 'tiers', label: 'Start order (optional): NAME=machine,machine; NAME=machine', defaultValue: d.tiers, required: false, validate: tiersError },
    { name: 'checks', label: 'Post-check lines (optional): TIER=text; TIER=text', defaultValue: d.checks, required: false },
    { name: 'description', label: 'Description (optional)', defaultValue: d.description, required: false },
  ];
}

/** Request body for POST/PUT /dr/plans. */
export function planBody(form, previous = []) {
  return {
    name: String(form.name).trim(),
    namespace: String(form.namespace).trim(),
    selector: parseSelector(form.selector),
    names: splitList(form.names),
    rpoMinutes: Number(form.rpoMinutes),
    rtoMinutes: Number(form.rtoMinutes),
    restoreTestDays: Number(form.restoreTestDays) || 30,
    backupSchedule: String(form.backupSchedule || '').trim() || null,
    tiers: tiersFrom(form.tiers, form.checks, previous),
    description: String(form.description || '').trim(),
  };
}

/** The edit form's starting values for an existing plan. */
export const planDefaults = (p) => ({
  ...p,
  selector: selectorText(p.selector),
  names: (p.names || []).join(', '),
  backupSchedule: p.backupSchedule || '',
  tiers: tiersText(p.tiers),
  checks: checksText(p.tiers),
});

export function humanMinutes(m) {
  const n = Math.max(0, Math.round(Number(m) || 0));
  if (n < 60) return `${n} min`;
  if (n < 2 * 1440) return n % 60 ? `${Math.floor(n / 60)} h ${n % 60} min` : `${Math.floor(n / 60)} h`;
  const h = Math.floor((n % 1440) / 60);
  return h ? `${Math.floor(n / 1440)} d ${h} h` : `${Math.floor(n / 1440)} d`;
}

export function humanSeconds(s) {
  if (s == null) return '—';
  return s < 90 ? `${Math.round(s)} s` : `${Math.floor(s / 60)} min ${Math.round(s % 60)} s`;
}

const STATUS = { pass: { label: 'Pass', tone: 'ok' }, fail: { label: 'Fail', tone: 'err' }, unknown: { label: 'Unknown', tone: 'warn' } };
export const statusInfo = (s) => STATUS[s] || STATUS.unknown;

const CHECK_LABEL = {
  exists: 'Machine exists',
  backup: 'Backup within RPO',
  offnode: 'Backup off the node',
  schedule: 'Backup schedule',
  schedule_rpo: 'Schedule often enough for RPO',
  restore_test: 'Restore tested',
  rto: 'Measured time within RTO',
  members: 'Machines in plan',
  tiers: 'Start order',
};
export const checkLabel = (id) => CHECK_LABEL[id] || id;

/** One line for the top of a readiness result. */
export function readinessHeadline(r) {
  if (!r) return '';
  const s = r.summary || {};
  const word = { pass: 'Ready', fail: 'Not ready', unknown: 'Not known to be ready' }[r.status] || r.status;
  return `${word}: ${s.pass || 0} machine(s) pass, ${s.fail || 0} fail, ${s.unknown || 0} unknown. RPO ${humanMinutes(r.rpoMinutes)}, RTO ${humanMinutes(r.rtoMinutes)}.`;
}

/** What a restore-test dry run shows, one line per machine. */
export function testLines(plan) {
  return (plan?.lines || []).map((l) => (
    l.verdict === 'will_test'
      ? `${l.machine}: would restore ${l.backup} into ${l.copy}, start it, measure, then delete it`
      : `${l.machine}: refused (${l.reason})`
  ));
}

export const testableCount = (plan) => (plan?.lines || []).filter((l) => l.verdict === 'will_test').length;

const OUTCOME = { passed: 'Passed', failed: 'FAILED', refused: 'Refused', pending: 'Waiting', running: 'Running' };
export const outcomeLabel = (o) => OUTCOME[o] || o;

/** The history table rows of one run. */
export function runRows(run) {
  return (run?.machines || []).map((m) => ({
    key: `${run.id}/${m.machine}`,
    machine: m.machine,
    outcome: outcomeLabel(m.outcome),
    restore: humanSeconds(m.restoreSeconds),
    start: humanSeconds(m.startSeconds),
    measured: humanSeconds(m.measuredRtoSeconds),
    cleanup: m.cleanup === 'not-needed' ? '—' : m.cleanup,
    reason: m.reason || '',
  }));
}

/** One table row per plan for the resource list. */
export function mapPlan(p) {
  return { id: p.name, name: p.name, status: 'Ready', ns: p.namespace, namespace: p.namespace, rpo: humanMinutes(p.rpoMinutes), rto: humanMinutes(p.rtoMinutes), raw: p };
}
