// Power requests in flight, per machine. Pure so the rules are testable. An op is
// { action, name, since, ackAt }: `ackAt` is null until the server answers the request, and the op
// ends only when a list fetched after that answer shows the wanted state (or it times out).

import { phaseKind } from './vmActions.js';

export const POWER_POLL_MS = 3000;
export const POWER_TIMEOUT_MS = 90_000;

export const POWER_VERBS = {
  start: { doing: 'Starting…', target: 'running', done: 'is running' },
  stop: { doing: 'Stopping…', target: 'halted', done: 'is stopped' },
  restart: { doing: 'Restarting…', target: 'running', done: 'has restarted' },
  pause: { doing: 'Pausing…', target: 'paused', done: 'is paused' },
  unpause: { doing: 'Unpausing…', target: 'running', done: 'is running again' },
};

export function beginOps(ops, rows, action, now) {
  const next = new Map(ops);
  for (const r of rows) next.set(r.id, { action, name: r.name, since: now, ackAt: null });
  return next;
}

export function ackOps(ops, ids, now) {
  const next = new Map(ops);
  for (const id of ids) if (next.has(id)) next.set(id, { ...next.get(id), ackAt: now });
  return next;
}

export function dropOps(ops, ids) {
  if (!ids.some((id) => ops.has(id))) return ops;
  const next = new Map(ops);
  for (const id of ids) next.delete(id);
  return next;
}

/** Ends the ops that reached their state or gave up. `fetchedAt` is when the request for `rows` was sent. */
export function reconcileOps(ops, rows, fetchedAt, now) {
  const byId = new Map((rows || []).map((r) => [r.id, r]));
  const reached = [];
  const timedOut = [];
  const gone = [];
  const failed = [];
  for (const [id, op] of ops) {
    if (op.ackAt == null) continue;
    const row = byId.get(id);
    const fresh = fetchedAt != null && fetchedAt >= op.ackAt;
    const verb = POWER_VERBS[op.action];
    const task = fresh ? row?.powerTask : null;
    if (fresh && !row) gone.push(id);
    // The server is still working on it: neither done (it may still read Running) nor late.
    else if (task?.phase === 'stopping') continue;
    else if (task?.phase === 'failed' && op.action === 'restart') failed.push({ id, ...op, reason: task.reason });
    else if (fresh && phaseKind(row.status, { deleting: row.deleting }) === verb.target) reached.push({ id, ...op });
    else if (now - op.ackAt >= POWER_TIMEOUT_MS) timedOut.push({ id, ...op, status: row?.status || 'Unknown' });
  }
  const ended = [...gone, ...[...reached, ...timedOut, ...failed].map((o) => o.id)];
  return { ops: ended.length ? dropOps(ops, ended) : ops, reached, timedOut, failed };
}

const SERVER_VERBS = { restart: 'Restarting…', resize: 'Resizing…' };

export function failureMessage(op) {
  return `Restart of ${op.name} failed and the machine may be off. ${op.reason || ''}`.trim();
}

/** Whether the server is still working on a restart or resize of any of these machines. */
export const serverBusy = (rows) => (rows || []).some((r) => r.powerTask?.phase === 'stopping');

/** A Stop may overtake a restart; every other power request waits for the one in flight. */
export const mayOvertake = (action, pending) => action === 'stop' && pending === 'restart';

export function timeoutMessage(op) {
  return `${op.name} has not finished ${POWER_VERBS[op.action].doing.replace('…', '').toLowerCase()} after ${POWER_TIMEOUT_MS / 1000}s; it still reports ${op.status}. Check its Events.`;
}

/** Rows as shown: a machine with an op in flight reads "Pausing…" and keeps its real status in `baseStatus`. */
export function decorateRows(rows, ops) {
  if (!ops.size && !serverBusy(rows)) return rows;
  return rows.map((r) => {
    const op = ops.get(r.id);
    const task = r.powerTask?.phase === 'stopping' ? SERVER_VERBS[r.powerTask.operation] : null;
    if ((!op && !task) || r.deleting) return r;
    const doing = op ? POWER_VERBS[op.action].doing : task;
    return { ...r, status: doing, baseStatus: r.status, powerOp: doing };
  });
}
