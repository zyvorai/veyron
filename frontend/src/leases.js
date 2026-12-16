// Machine leases (a machine is stopped, or deleted if allowed, when its time runs out) and the machine
// health score. The server decides everything; these are the forms and the table rows.

export const LEASE_NOTE =
  'A lease stops the machine when its time runs out (about a minute after). A lease that deletes also removes its disk; '
  + 'it needs an admin and the operator must have set VEYRON_LEASE_ALLOW_DELETE=true on veyron-api, otherwise the machine is only stopped. '
  + 'Machines labelled veyron.io/protected and infrastructure namespaces are never touched.';

export const ACTION_OPTIONS = [
  { value: 'stop', label: 'Stop it (keeps the disk)' },
  { value: 'delete', label: 'Delete it and its disk (admin, must be enabled on the server)' },
];

const DNS = /^[a-z0-9]([a-z0-9.-]{0,61}[a-z0-9])?$/;
const dnsError = (v) => (DNS.test(String(v).trim()) && String(v).trim() !== 'all' ? null : 'A lowercase name');
const hoursError = (v) => (Number(v) > 0 && Number(v) <= 24 * 366 ? null : 'A number of hours, up to 8784');

/** Fields of the Set lease dialog; `admin` adds the delete action. */
export function leaseFields({ admin = false, namespace = '', name = '' } = {}) {
  const fields = [
    { name: 'namespace', label: 'Namespace', defaultValue: namespace, validate: dnsError },
    { name: 'name', label: 'Machine', defaultValue: name, validate: dnsError },
    { name: 'hours', label: 'Hours from now', defaultValue: 8, validate: hoursError },
  ];
  if (admin) fields.push({ name: 'action', label: 'When it ends', options: ACTION_OPTIONS, defaultValue: 'stop' });
  return fields;
}

export const extendFields = () => [{ name: 'hours', label: 'Hours to add', defaultValue: 4, validate: hoursError }];

/** Request body for PUT /machines/:ns/:name/lease. Delete is sent only with its explicit confirmation. */
export function leaseBody(form) {
  const body = { hours: Number(form.hours) };
  if (form.action === 'delete') {
    body.action = 'delete';
    body.confirmDelete = true;
  }
  return body;
}

/** "3h 20m", "2d 4h", or "ended". */
export function leftText(secs) {
  if (secs == null) return '—';
  if (secs <= 0) return 'ended';
  if (secs >= 86400) return `${Math.floor(secs / 86400)}d ${Math.floor((secs % 86400) / 3600)}h`;
  if (secs >= 3600) return `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m`;
  return `${Math.max(1, Math.floor(secs / 60))}m`;
}

/** One table row for a lease. */
export function mapLease(l) {
  const expired = l.state === 'expired';
  return {
    id: `${l.namespace}/${l.name}`,
    name: l.name,
    ns: l.namespace,
    namespace: l.namespace,
    status: l.state === 'invalid' ? 'Invalid' : expired ? 'Ended' : 'Active',
    ends: l.expiresAt ? new Date(l.expiresAt).toLocaleString() : '—',
    left: leftText(l.secondsLeft),
    then: l.action === 'delete' ? 'Delete' : 'Stop',
    note: l.note || (l.protected ? 'Protected: never reaped' : ''),
    protected: !!l.protected,
    raw: l,
  };
}

// ---- health

const GRADE_WORD = { healthy: 'Healthy', degraded: 'Degraded', unhealthy: 'Unhealthy' };

/** One table row for a machine's health. */
export function mapHealth(h) {
  return {
    id: `${h.namespace}/${h.name}`,
    name: h.name,
    ns: h.namespace,
    namespace: h.namespace,
    score: h.score,
    status: GRADE_WORD[h.grade] || h.grade,
    phase: h.phase,
    why: h.reasons?.[0]?.detail || 'Nothing wrong found',
    reasons: h.reasons || [],
    notes: h.notes || [],
    repairs: h.repairs || [],
    raw: h,
  };
}

/** Machines that need a look, worst first. */
export const needAttention = (rows) => rows.filter((r) => r.score < 80).sort((a, b) => a.score - b.score);

export function summaryText(s) {
  if (!s || !s.total) return 'No machines.';
  return `${s.healthy} healthy, ${s.degraded} degraded, ${s.unhealthy} unhealthy of ${s.total} (average ${s.averageScore})`;
}
