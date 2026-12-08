// Mirrors the server's route-level minimum roles (src/api/auth_context.rs): readonly can only read,
// write can mutate VMs/snapshots/etc, and a few cluster-wide actions need admin. The server is the
// source of truth and still enforces everything (403); this only hides controls that would fail.
import { createContext, useContext } from 'react';

const ADMIN_ONLY_ACTS = new Set(['cordon', 'uncordon', 'reboot', 'restore', 'publish', 'capture', 'reclaim']);

/** The machine rows, so fixes deep in a page know which machines cannot be controlled. Provided by App. */
export const VmRowsContext = createContext([]);

/** `ns/name` of machines with a snapshot save or restore under way. Provided by App. */
export const SavingContext = createContext(new Set());

/** The signed-in role, for controls deep in a page. Provided by App. */
export const RoleContext = createContext('admin');
export const useIsAdmin = () => normRole(useContext(RoleContext)) === 'admin';
export const useCanMutate = () => canMutate(useContext(RoleContext));

export function normRole(role) {
  const r = String(role || 'readonly').toLowerCase();
  return r === 'admin' || r === 'write' ? r : 'readonly';
}

export function canMutate(role) {
  return normRole(role) !== 'readonly';
}

/** `res` is the resource the action belongs to; it may name more actions as admin-only. */
export function canAct(role, action, res) {
  const r = normRole(role);
  if (r === 'admin') return true;
  // Reading logs changes nothing. A console is keyboard access to the guest, so it is not in this.
  if (action === 'logs') return true;
  if (r === 'readonly') return false;
  return !ADMIN_ONLY_ACTS.has(action) && !res?.adminActs?.includes(action);
}
