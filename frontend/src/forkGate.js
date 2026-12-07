// "Fork live" needs the FluxVM backend (Kairon). The API reports can_fork per machine;
// null/undefined (KubeVirt, older API) means no opinion, so the action stays available.
export function forkDisabledReason(row) {
  if (!row || row.canFork !== false) return '';
  return row.forkBlocker || 'Needs the FluxVM backend; this machine does not run on it';
}
