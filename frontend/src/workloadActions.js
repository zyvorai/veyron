// Everyday lifecycle actions for pods and workloads, planned in one place so the page, the
// menu and the tests agree on what each one asks and what it calls.

import { shQuote, AUDIT_NOTE } from './commands.js';
import { affected, impactOf } from './blastRadius.js';

const label = (row) => `${row.ns}/${row.name}`;
const podRestartCommand = (row) => ({
  commands: [`kubectl delete pod ${shQuote(row.name)} -n ${shQuote(row.ns)}`],
  exact: true,
  notes: ['Veyron first checks that a controller will replace the pod; kubectl deletes it either way.', AUDIT_NOTE],
});
const isDaemon = (row) => /daemon/i.test(row?.type || '');
const count = (row) => (Number.isFinite(Number(row?.replicas)) ? Number(row.replicas) : null);

/** The actions that make sense for this row right now; the API refuses the rest with a reason. */
export function visibleWorkloadActs(acts, row) {
  const n = count(row);
  return (acts || []).filter((a) => {
    if (isDaemon(row) && ['stop', 'start', 'scaleup', 'scaledown'].includes(a)) return false;
    if (a === 'stop' && n === 0) return false;
    if (a === 'start' && n !== null && n > 0) return false;
    if (a === 'scaledown' && n === 0) return false;
    if (a === 'undo' && !row?.undo) return false;
    return true;
  });
}

/** The question for a step, offering its command when the step has one. */
export function stepQuestion(step, client) {
  return {
    ...step.confirm,
    ...(step.preview ? { command: () => step.preview(client) } : {}),
    ...(step.affects ? { impact: impactOf([step.affects], client) } : {}),
  };
}

/** What `act` does to a workload row: an optional confirmation, the call, and the closing message. */
export function workloadStep(act, row) {
  if (!row) return { error: 'Select a workload first' };
  const n = count(row);
  const call = (verb, body) => (api) => api.workloadAction(row.ns, row.type, row.name, verb, body);
  const preview = (verb, replicas) => (api) => api.workloadCommand(row.ns, row.type, row.name, verb, replicas);
  const affects = (action, replicas) => affected(row.type, action, row, replicas == null ? {} : { replicas });
  switch (act) {
    case 'restart':
      return {
        confirm: { title: `Restart ${label(row)}?`, message: 'Its pods are replaced one at a time, so it keeps serving while it restarts.', confirmLabel: 'Restart' },
        preview: preview('restart'),
        affects: affects('restart'),
        run: call('restart'),
        done: () => `${row.name}: rolling restart started`,
      };
    case 'stop':
      if (isDaemon(row)) return { error: 'A DaemonSet cannot be stopped by scaling' };
      if (n === 0) return { error: `${row.name} is already stopped` };
      return {
        confirm: { title: `Stop ${label(row)}?`, message: `Scales it to 0, so it stops serving. Start brings back ${n ?? 'the same number of'} pod${n === 1 ? '' : 's'}.`, confirmLabel: 'Stop', danger: true },
        preview: preview('stop'),
        affects: affects('stop'),
        run: call('stop'),
        done: () => `${row.name} stopped`,
      };
    case 'start':
      if (isDaemon(row)) return { error: 'A DaemonSet is always running' };
      if (n !== null && n > 0) return { error: `${row.name} is already running` };
      return { run: call('start'), done: (r) => `${row.name} started with ${r?.replicas ?? 1} pod${r?.replicas === 1 || r?.replicas == null ? '' : 's'}` };
    case 'scaleup':
      if (isDaemon(row)) return { error: 'A DaemonSet runs one pod per node and has no replica count' };
      return { run: call('scale', { replicas: (n ?? 0) + 1 }), done: (r) => `${row.name}: ${r?.replicas ?? (n ?? 0) + 1} replicas requested` };
    case 'scaledown':
      if (isDaemon(row)) return { error: 'A DaemonSet runs one pod per node and has no replica count' };
      if (!n) return { error: `${row.name} is already at 0` };
      return {
        confirm: n === 1 ? { title: `Scale ${label(row)} to 0?`, message: 'It stops serving until you scale it up or Start it.', confirmLabel: 'Scale down', danger: true } : null,
        preview: preview('scale', n - 1),
        affects: affects('scale', n - 1),
        run: call('scale', { replicas: n - 1 }),
        done: () => `${row.name}: ${n - 1} replica${n - 1 === 1 ? '' : 's'} requested`,
      };
    case 'undo':
      if (!row.undo) return { error: `Nothing to undo on ${row.name}` };
      return {
        confirm: { title: `Undo the last change to ${label(row)}?`, message: `Reverses: ${row.undo}. It is refused if the replica count was changed since.`, confirmLabel: 'Undo' },
        preview: preview('undo'),
        affects: affects('undo'),
        run: call('undo'),
        done: (r) => `${row.name}: back to ${r?.replicas ?? 'the earlier count'}`,
      };
    default:
      return null;
  }
}

/** What `act` does to a pod row. A restart deletes the pod; its controller makes the replacement. */
export function podStep(act, row) {
  if (!row) return { error: 'Select a pod first' };
  if (act !== 'restart') return null;
  return {
    confirm: { title: `Restart ${label(row)}?`, message: 'The pod is deleted and its controller starts a replacement. A pod with no controller is refused, so it cannot be lost this way.', confirmLabel: 'Restart', danger: true },
    preview: () => Promise.resolve(podRestartCommand(row)),
    affects: affected('pod', 'restart', row),
    run: (api) => api.restartPod(row.ns, row.name),
    done: () => `${row.name}: restarting`,
  };
}

/** Prompt fields for "set the replica count" from a form (the Apps page). */
export function replicaField(current) {
  return {
    name: 'replicas',
    label: 'Replicas (0 to 100)',
    defaultValue: String(current ?? 1),
    validate: (v) => (Number.isInteger(Number(v)) && String(v).trim() !== '' && Number(v) >= 0 && Number(v) <= 100 ? null : 'A whole number from 0 to 100'),
  };
}

const STOPPED = /^(stopped|halted|exited|failed)$/i;

/** Stop only while it runs; Start only when it does not. */
export function visibleContainerActs(acts, row) {
  const off = STOPPED.test(row?.status || '');
  return (acts || []).filter((a) => !(a === 'stop' && off) && !(a === 'start' && !off));
}

/** What `act` does to a Kairon container row. */
export function containerStep(act, row) {
  if (!row) return { error: 'Select a container first' };
  const l = `${row.ns}/${row.name}`;
  const call = (verb) => (api) => api.containerPower(row.ns, row.name, verb);
  switch (act) {
    case 'stop':
      return { confirm: { title: `Stop ${l}?`, message: 'The container stops. Start runs it again; what it wrote outside a volume may be reset.', confirmLabel: 'Stop', danger: true }, affects: affected('vm', 'stop', row), run: call('stop'), done: () => `${row.name}: stop requested` };
    case 'start':
      return { run: call('start'), done: (r) => r?.note || `${row.name}: start requested` };
    case 'restart':
      return { confirm: { title: `Restart ${l}?`, message: 'The container is stopped and started again.', confirmLabel: 'Restart', danger: true }, affects: affected('vm', 'restart', row), run: call('restart'), done: (r) => r?.note || `${row.name}: restarting` };
    default:
      return null;
  }
}
