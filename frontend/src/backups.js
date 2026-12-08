// On-demand backups are Kairon MachineBackups. What they cover is fixed by Kairon, so say it before asking.
import { validMachineName } from './snapshotCaps.js';

export const BACKUP_NOTE =
  'Copies the disks of a machine that boots from an image. The copy is stored on that machine’s node, so it is lost if the node is. Machines that boot from volumes need snapshots instead.';

/** "namespace/name" or a bare name (namespace "default"). */
export function backupTarget(text) {
  const parts = String(text || '').trim().split('/');
  return parts.length === 2 ? { namespace: parts[0], vm_name: parts[1] } : { namespace: 'default', vm_name: parts.join('/') };
}

export function backupTargetError(text) {
  const { namespace, vm_name } = backupTarget(text);
  return validMachineName(namespace) && validMachineName(vm_name) ? '' : 'Enter a machine as namespace/name.';
}

const IN_FLIGHT = /^(pending|running|in progress)$/i;

/** Why "restore" or "run now" cannot work on this backup yet; '' when it can. */
export function backupActionBlock(action, row) {
  const status = row?.status || '';
  if (action === 'run' && IN_FLIGHT.test(status)) return 'This backup is still being taken';
  if (action === 'restore' && !/^(ready|succeeded|completed)$/i.test(status)) return 'Only a finished backup can be restored';
  return '';
}

/** Choices for the "back up a machine" picker. Nothing is chosen for the person. */
export function backupChoices(machines) {
  return [{ value: '', label: 'Choose a machine…' }, ...machines.map((v) => ({ value: `${v.ns}/${v.name}`, label: `${v.ns}/${v.name}` }))];
}
