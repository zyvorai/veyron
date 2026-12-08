// Snapshots and checkpoint restores that have not finished: requests still open from this browser, and
// the rows the server reports as Saving or Restoring. Buttons for the same machine stay off meanwhile.
import { useSyncExternalStore } from 'react';

const listeners = new Set();
let pending = new Set();

const set = (next) => {
  pending = next;
  for (const f of listeners) f();
};
const subscribe = (f) => {
  listeners.add(f);
  return () => listeners.delete(f);
};

/** Runs `call` unless the same request is already open. `key` is `ns/machine` for a save. */
export async function whileSaving(key, call) {
  if (pending.has(key)) throw new Error('That request is already running; wait for it to finish.');
  set(new Set([...pending, key]));
  try {
    return await call();
  } finally {
    set(new Set([...pending].filter((k) => k !== key)));
  }
}

export const usePendingSaves = () => useSyncExternalStore(subscribe, () => pending, () => pending);

export const UNFINISHED = /^(saving|restoring)$/i;

/** Machines (`ns/name`) with a save or restore under way. */
export function savingKeys(snapshotRows, open = new Set()) {
  const out = new Set(open);
  for (const s of snapshotRows || []) if (UNFINISHED.test(s.status || '')) out.add(`${s.ns || 'default'}/${s.vm}`);
  return out;
}

export const savingWhy = (vm) => `A snapshot of ${vm} is still being saved or restored; wait for it to finish.`;

/** Why this action must wait for a save or restore already under way, or ''. */
export function savingBlock(kind, action, targets, saving) {
  const vmOf = (t) => {
    if (kind === 'VirtualMachine' && action === 'snapshot') return t.name;
    if (kind === 'Snapshot' && (action === 'restore' || (action === 'delete' && UNFINISHED.test(t.status || '')))) return t.vm;
    return null;
  };
  const busy = (targets || []).find((t) => vmOf(t) && saving?.has(`${t.ns || 'default'}/${vmOf(t)}`));
  return busy ? savingWhy(vmOf(busy)) : '';
}
