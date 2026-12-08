// What a machine that was just created is waiting for. Kairon reports no progress while a node
// prepares the boot image, so this says only what the Machine shows: whether a host is assigned.
import { isStarting } from './attention.js';

export function startingNote(row) {
  if (row?.status !== 'Pending' || row.powerOp || !isStarting(row)) return '';
  const said = row.message || '';
  if (/copying the disk/i.test(said)) return `Kairon is ${said}.`;
  // Anything else Kairon says is a problem, and the remedy panel shows it.
  if (said) return '';
  if (!row.host || row.host === '—') return 'Waiting for Kairon to assign it to a host.';
  return `Assigned to host ${row.host}, which has not reported it started yet. A first start can include downloading and preparing the boot image there, which takes a few minutes; Kairon reports no progress for that step.`;
}
