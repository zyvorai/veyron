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
