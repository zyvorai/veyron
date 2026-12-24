// Typed machine verbs for the ⌘K palette: "restart web-01", "snapshot db-01". The palette only
// offers a verb the machine can take right now and the role may use; choosing it hands off to the
// same code path as the Machines page buttons (confirmations, busy checks and all), it does not
// call the API itself.

import { canAct } from './roles.js';
import { phaseKind, vmActions } from './vmActions.js';

export const VERB_GROUP = 'Machine actions';

/** Words that should also find a verb, on top of its own name. */
export const VERBS = {
  start: { label: 'Start', hint: 'Power on', keywords: ['boot', 'power on', 'turn on'] },
  stop: { label: 'Stop', hint: 'Power off, the disk is kept', keywords: ['shutdown', 'shut down', 'power off', 'halt', 'turn off'] },
  restart: { label: 'Restart', hint: 'Power off and on again', keywords: ['reboot', 'bounce', 'cycle'] },
  pause: { label: 'Pause', hint: 'Freeze the guest in memory', keywords: ['suspend', 'freeze'] },
  unpause: { label: 'Unpause', hint: 'Resume a paused machine', keywords: ['resume', 'continue'] },
  snapshot: { label: 'Snapshot', hint: 'Save a restore point', keywords: ['snap', 'restore point', 'checkpoint'] },
};

const POWER_ORDER = ['start', 'stop', 'restart', 'pause', 'unpause'];
// A snapshot of something being deleted or changing state would only be refused.
const SNAPSHOT_KINDS = new Set(['running', 'paused', 'halted']);

/** The verbs this machine row can take right now (before the role check). */
export function verbsFor(row) {
  if (!row || row.deleting) return [];
  const status = row.baseStatus && row.powerOp ? row.baseStatus : row.status;
  const acts = vmActions(status, { deleting: row.deleting, pending: row.powerOp || '' });
  const out = POWER_ORDER.filter((a) => acts[a].visible && acts[a].enabled);
  if (!row.powerOp && SNAPSHOT_KINDS.has(phaseKind(status, { deleting: row.deleting }))) out.push('snapshot');
  return out;
}

/** Palette items for every machine and verb the role may use. `run(verb, row)` is what choosing one does. */
export function verbItems(rows, role, run, icons = {}) {
  const out = [];
  for (const row of rows || []) {
    if (!row?.name) continue;
    for (const verb of verbsFor(row)) {
      if (!canAct(role, verb)) continue;
      const v = VERBS[verb];
      out.push({
        key: `verb:${verb}:${row.id}`,
        group: VERB_GROUP,
        label: `${v.label} ${row.name}`,
        hint: [v.hint, row.ns && row.ns !== 'default' ? row.ns : null].filter(Boolean).join(' · '),
        keywords: v.keywords,
        status: row.status,
        I: icons[verb],
        run: () => run(verb, row),
      });
    }
  }
  return out;
}

export const PENDING_VERB_MS = 10_000;

/**
 * A verb picked in the palette runs once the Machines page is showing and its list has the machine.
 * 'run' with the row, 'wait' (list not there yet), or 'drop' when the machine never showed up.
 */
export function resolvePendingVerb(pending, rows, now) {
  if (!pending) return { step: 'none' };
  // Never run a verb picked long ago: the page may only re-render much later, and the user has moved on.
  if (now - pending.at > PENDING_VERB_MS) return { step: 'drop' };
  const row = (rows || []).find((r) => r.id === pending.id);
  return row ? { step: 'run', row } : { step: 'wait' };
}
