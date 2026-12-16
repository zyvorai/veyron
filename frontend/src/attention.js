// What "needs a look": one list behind the notification bell, the page headline numbers and Mission Control.

import { isCheckpoint } from './snapshotCaps.js';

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
// An alert row carries what its object says now; the old event's text is not the current state.
export const lostControl = (row) =>
  row?.alert
    ? !!row.needsPowerCycle
    : row?.control?.reason === 'ControlSocketMissing' || /control socket is missing/i.test(row?.message || '');

/** The machine row with this name, only when FluxVM has lost control of it. */
export const lostVm = (vms, ns, name) =>
  (vms || []).find((v) => v.name === name && (v.ns || 'default') === (ns || 'default') && lostControl(v)) || null;

export const cycleFirst = (name) => `${name} needs a power cycle first: FluxVM cannot control it.`;

// Actions that go through the machine's hypervisor. Start, stop, restart and delete do not: they are the way out.
const ON_MACHINE = ['pause', 'unpause', 'migrate', 'snapshot', 'fork', 'capture', 'eject', 'resize'];

/**
 * Why `action` on these rows of resource `kind` cannot work, or ''. `vms` are the machine rows,
 * needed for rows that only name their machine.
 */
export function controlBlock(kind, action, targets, vms) {
  const of = (t) => {
    if (kind === 'VirtualMachine') return ON_MACHINE.includes(action) && lostControl(t) ? t.name : null;
    const touches =
      (kind === 'Backup' && action === 'run')
      || (kind === 'Schedule' && action === 'run')
      // A disk snapshot restores into a new machine; only a checkpoint rewinds this one.
      || (kind === 'Snapshot' && action === 'restore' && isCheckpoint(t));
    return touches && lostVm(vms, t.ns, t.vm) ? t.vm : null;
  };
  const names = [...new Set((targets || []).map(of).filter(Boolean))];
  return names.map(cycleFirst).join(' ');
}

/** What the list says next to "Running" when FluxVM cannot fully control the machine; '' otherwise. */
// `control` is Kairon's RuntimeControllable condition object; a table column of the same name is just text.
export const controlFlag = (row) => (lostControl(row) ? 'Needs power cycle' : typeof row?.control === 'object' && row.control ? 'Runtime error' : '');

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

/**
 * Machine-list tiles that add up: every row lands in exactly one of healthy, starting, stopped or need a look.
 * Pending/Provisioning inside the grace period are "starting"; Error, Failed and the like need a look.
 */
export function machineTiles(rows, okStatuses) {
  const t = { total: (rows || []).length, healthy: 0, starting: 0, stopped: 0, attention: 0 };
  for (const r of rows || []) {
    if (controlFlag(r)) t.attention += 1;
    else if (okStatuses.includes(r.status)) t.healthy += 1;
    else if (isStarting(r)) t.starting += 1;
    else if (/^(halted|stopped|shutoff|paus)/i.test(String(r.status || '').replace(/[\s…._-]/g, ''))) t.stopped += 1;
    else t.attention += 1;
  }
  return t;
}
