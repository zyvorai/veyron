// What "needs a look": one list behind the notification bell, the page headline numbers and Mission Control.

/** A machine, pod or claim that has only just been created is allowed this long to leave a starting state. */
export const STARTING_GRACE_MIN = 5;
const STARTING = new Set(['Pending', 'Provisioning']);
const WARN = new Set(['Degraded', 'Failed', 'Pending', 'Cordoned']);
const UNIT_MIN = { d: 1440, h: 60, m: 1, s: 1 / 60 };

/** Minutes since creation from the API's age strings ("just now", "0m", "1h2m", "2d3h") or a timestamp; null if unknown. */
export function ageMinutes(age, now = Date.now()) {
  const s = String(age ?? '').trim();
  if (s === 'just now') return 0;
  if (/^(\d+[dhms])+( ago)?$/.test(s)) {
    return [...s.matchAll(/(\d+)([dhms])/g)].reduce((a, [, n, u]) => a + Number(n) * UNIT_MIN[u], 0);
  }
  if (/^\d{4}-\d\d-\d\dT/.test(s)) {
    const t = Date.parse(s);
    return Number.isFinite(t) ? Math.max(0, (now - t) / 60000) : null;
  }
  return null;
}

/** Still starting for the first time. An unknown age gets no grace. */
export function isStarting(row) {
  if (!STARTING.has(row?.status)) return false;
  const m = ageMinutes(row.age);
  return m != null && m < STARTING_GRACE_MIN;
}

/** The machine shows Running but FluxVM can no longer control it. */
export const lostControl = (row) =>
  row?.control?.reason === 'ControlSocketMissing' || /control socket is missing/i.test(row?.message || '');

/** What the list says next to "Running" when FluxVM cannot fully control the machine; '' otherwise. */
export const controlFlag = (row) => (lostControl(row) ? 'Needs power cycle' : row?.control ? 'Runtime error' : '');

export const needsLook = (row) => (WARN.has(row?.status) && !isStarting(row)) || !!controlFlag(row);

export const warnCount = (rows) => (rows || []).filter(needsLook).length;

const SOURCES = [
  ['vms', 'Machine'],
  ['pods', 'Pod'],
  ['pvcs', 'Volume claim'],
  ['snapshots', 'Snapshot'],
];

/** The things behind the bell's number, each with the page and row to open. */
export function attentionItems(data) {
  return SOURCES.flatMap(([page, kind]) =>
    (data?.[page]?.rows || []).filter(needsLook).map((row) => ({
      page,
      id: row.id,
      title: lostControl(row)
        ? `${kind} ${row.name} cannot be controlled: power-cycle it`
        : row.control ? `${kind} ${row.name} reports a runtime error` : `${kind} ${row.name} is ${row.status}`,
      detail: [row.ns, row.reason].filter(Boolean).join(' · '),
    })),
  );
}
