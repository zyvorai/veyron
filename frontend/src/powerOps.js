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
  for (const [id, op] of ops) {
    if (op.ackAt == null) continue;
    const row = byId.get(id);
    const fresh = fetchedAt != null && fetchedAt >= op.ackAt;
    const verb = POWER_VERBS[op.action];
    if (fresh && !row) gone.push(id);
    else if (fresh && phaseKind(row.status, { deleting: row.deleting }) === verb.target) reached.push({ id, ...op });
    else if (now - op.ackAt >= POWER_TIMEOUT_MS) timedOut.push({ id, ...op, status: row?.status || 'Unknown' });
  }
  const ended = [...gone, ...reached.map((o) => o.id), ...timedOut.map((o) => o.id)];
  return { ops: ended.length ? dropOps(ops, ended) : ops, reached, timedOut };
}

export function timeoutMessage(op) {
  return `${op.name} has not finished ${POWER_VERBS[op.action].doing.replace('…', '').toLowerCase()} after ${POWER_TIMEOUT_MS / 1000}s; it still reports ${op.status}. Check its Events.`;
}

/** Rows as shown: a machine with an op in flight reads "Pausing…" and keeps its real status in `baseStatus`. */
export function decorateRows(rows, ops) {
  if (!ops.size) return rows;
  return rows.map((r) => {
    const op = ops.get(r.id);
    if (!op || r.deleting) return r;
    const { doing } = POWER_VERBS[op.action];
    return { ...r, status: doing, baseStatus: r.status, powerOp: doing };
  });
}
