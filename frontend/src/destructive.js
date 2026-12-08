// The one door to every destructive API call. `destructiveApi` is imported here and nowhere else
// (__tests__/destructive.test.js enforces it): a caller only gets it after the user said yes.

import { destructiveApi } from './api.js';
import { askConfirm } from './dialogCore.js';

/**
 * Ask first, then run `fn(destroy)`. Resolves false, with nothing called, when the user cancels.
 * `title` and `message` are required so a dialog always says what is about to happen.
 */
export async function confirmDestroy({ title, message, confirmLabel = 'Delete' }, fn, { ask = askConfirm } = {}) {
  if (!title || !message) throw new Error('A destructive action needs a title and a message');
  if ((await ask({ title, message, confirmLabel, danger: true })) !== true) return false;
  await fn(destructiveApi);
  return true;
}

const MAX_NAMES = 10;

/** Title and message for deleting `targets`; several at once are always counted and listed. */
export function deletePrompt(noun, targets, { plural = `${noun}s`, note = 'This cannot be undone.', verb = 'Delete' } = {}) {
  const names = targets.map((t) => t.name);
  if (targets.length === 1) {
    return { title: `${verb} ${noun} ${names[0]}?`, message: `${verb} ${noun} ${names[0]}? ${note}`, confirmLabel: verb };
  }
  const shown = names.slice(0, MAX_NAMES).join('\n');
  const rest = names.length > MAX_NAMES ? `\n…and ${names.length - MAX_NAMES} more` : '';
  return {
    title: `${verb} ${targets.length} ${plural}?`,
    message: `${verb} ${targets.length} ${plural}? ${note}\n\n${shown}${rest}`,
    confirmLabel: `${verb} ${targets.length}`,
  };
}

const nsOf = (t) => t.ns || 'default';
const each = (targets, call) => async (d) => {
  for (const t of targets) await call(d, t);
};

/** A bulk request answers 200 even when machines failed; turn that into an error that names them. */
export function bulkFailures(resp) {
  return (resp?.results || []).filter((r) => !r.ok);
}

export function bulkError(failed) {
  return new Error(failed.map((f) => `${f.name}: ${f.error || 'failed'}`).join('; '));
}

/** VM delete: one call for one machine, one bulk call per namespace for several. */
async function deleteMachines(d, targets) {
  if (targets.length === 1) {
    await d.deleteVm(nsOf(targets[0]), targets[0].name);
    return;
  }
  const byNs = new Map();
  for (const t of targets) byNs.set(nsOf(t), [...(byNs.get(nsOf(t)) || []), t.name]);
  const failed = [];
  for (const [ns, names] of byNs) failed.push(...bulkFailures(await d.bulkDeleteVms(ns, names)));
  if (failed.length) throw bulkError(failed);
}

/**
 * What "Delete" means on each resource page: the confirm text and the calls to make once confirmed.
 * Returns { error } when nothing may be deleted, null when the page has no delete.
 */
export function deletePlan(page, targets, { onNote } = {}) {
  const plan = (noun, call, opts) => ({ ...deletePrompt(noun, targets, opts), run: each(targets, call) });
  switch (page) {
    case 'vms': {
      const one = targets.length === 1;
      return {
        ...deletePrompt('machine', targets, {
          note: `The machine${one ? '' : 's'} and ${one ? 'its' : 'their'} disks are removed. This cannot be undone.`,
        }),
        run: (d) => deleteMachines(d, targets),
      };
    }
    case 'snapshots':
      return plan('snapshot', async (d, t) => {
        const r = await d.deleteSnapshot(nsOf(t), t.name);
        const note = r?.data?.note || r?.note;
        if (note) onNote?.(note);
      });
    case 'backups':
      return plan('backup', (d, t) => d.deleteBackup(t.name || t.id, t.ns));
    case 'pvcs':
      return plan('disk', (d, t) => d.deletePvc(nsOf(t), t.name), { note: 'The volume and the data on it are removed. This cannot be undone.' });
    case 'images':
      if (targets.some((t) => !t.catalog)) return { error: 'Only catalog images can be deleted here' };
      return plan('catalog image', (d, t) => d.deleteMachineImage(t.name), {
        note: 'It is removed from the catalog and new machines can no longer boot from it. This cannot be undone.',
      });
    case 'pods':
      return plan('pod', (d, t) => d.deletePod(nsOf(t), t.name), { note: 'Its controller may start a replacement.' });
    case 'networks':
      return plan('network', (d, t) => d.deleteNad(nsOf(t), t.name));
    case 'templates':
      if (targets.some((t) => !t.catalog)) return { error: 'Builtin templates cannot be deleted' };
      return plan('template', (d, t) => d.deleteTemplate(t.name));
    case 'migrations':
      return plan('migration', (d, t) => d.cancelMigration(nsOf(t), t.vm, t.id || t.name), {
        verb: 'Cancel',
        note: 'The migration is stopped.',
      });
    case 'schedules':
      return plan('snapshot schedule', (d, t) => d.deleteSnapshotSchedule(t.ns, t.name), { note: 'Existing snapshots are kept.' });
    default:
      return null;
  }
}
