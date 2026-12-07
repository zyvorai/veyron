// Pure helpers for scheduled snapshots (no React, no network), so they can be tested.

const UNIT = { m: 60, h: 3600, d: 86400 };

/**
 * Turn what an operator types into the cadence part of the API body.
 * Accepts `daily 02:00`, `every 6h` / `every 30m` / `every 2d`, or a 5-field cron
 * (the server maps the cron shapes Kairon can run and refuses the rest).
 */
export function parseCadence(text) {
  const t = String(text || '').trim().toLowerCase();
  if (!t) return { error: 'Enter when to snapshot.' };
  let m = t.match(/^daily(?:\s+at)?\s+(\d{1,2}):(\d{2})$/);
  if (m) {
    const [h, min] = [Number(m[1]), Number(m[2])];
    if (h > 23 || min > 59) return { error: 'Time must be HH:MM, 00:00 to 23:59 (UTC).' };
    return { body: { daily_at: `${String(h).padStart(2, '0')}:${String(min).padStart(2, '0')}` } };
  }
  m = t.match(/^every\s+(\d+)\s*([mhd])$/);
  if (m) {
    const seconds = Number(m[1]) * UNIT[m[2]];
    if (seconds < 60) return { error: 'The shortest interval is 1 minute.' };
    return { body: { interval_seconds: seconds } };
  }
  if (t.split(/\s+/).length === 5 || t.split(/\s+/).length === 6) return { body: { cron: t } };
  return { error: 'Use "daily 02:00", "every 6h", or a cron like "0 2 * * *" (UTC).' };
}

/** Whole non-negative integer from a prompt, or null when blank/invalid. */
export function wholeNumber(text) {
  const n = parseInt(String(text ?? '').trim(), 10);
  return Number.isFinite(n) && n >= 0 ? n : null;
}

/** Build the create body for one VM. Zero or blank means "no limit" for that retention rule. */
export function createBody({ ns, vm, cadenceText, keep, days }) {
  const c = parseCadence(cadenceText);
  if (c.error) return { error: c.error };
  const body = { namespace: ns, vm_name: vm, ...c.body, max_snapshots: wholeNumber(keep) || 0 };
  const d = wholeNumber(days);
  if (d) body.retention_days = d;
  return { body };
}

/** What the Protection card says about a VM, from `GET /vms/:ns/:name/snapshot-policy`. */
export function protectionState(policy) {
  if (!policy) return { label: 'Unknown', tone: 'warn', detail: '' };
  const live = (policy.schedules || []).filter((s) => s.enabled);
  if (!policy.protected) return { label: 'Not protected', tone: 'warn', detail: 'No snapshot schedule covers this VM.' };
  if (!live.length) return { label: 'Paused', tone: 'warn', detail: 'Every schedule covering this VM is paused.' };
  const bad = live.find((s) => s.last_status === 'error');
  if (bad) return { label: 'Last run failed', tone: 'err', detail: bad.last_error || 'See the schedule.' };
  return { label: 'Protected', tone: 'ok', detail: live.map((s) => s.cron).join(', ') };
}

/** Retention in words: "keep 7, up to 14 days", "keep all". */
export function retentionLabel(s) {
  const parts = [];
  if (s?.max_snapshots) parts.push(`last ${s.max_snapshots}`);
  if (s?.retention_days) parts.push(`${s.retention_days} day${s.retention_days === 1 ? '' : 's'}`);
  return parts.length ? `keep ${parts.join(', ')}` : 'keep all';
}

/** Request for a table action on a schedule row. */
export function scheduleAction(action) {
  if (action === 'run') return { method: 'POST', suffix: '/run' };
  if (action === 'pause') return { method: 'PUT', body: { enabled: false } };
  if (action === 'unpause') return { method: 'PUT', body: { enabled: true } };
  return null;
}
