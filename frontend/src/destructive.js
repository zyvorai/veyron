// The one door to every destructive API call. `destructiveApi` is imported here and nowhere else
// (__tests__/destructive.test.js enforces it): a caller only gets it after the user said yes.

import { destructiveApi } from './api.js';
import { askConfirm } from './dialogCore.js';
import { deleteCommand, mergeShown, showCommand } from './commands.js';
import { lostControl } from './attention.js';
import { pageImpact } from './blastRadius.js';

/**
 * Ask first, then run `fn(destroy)`. Resolves false, with nothing called, when the user cancels.
 * `title` and `message` are required so a dialog always says what is about to happen.
 */
export async function confirmDestroy({ title, message, confirmLabel = 'Delete', command, impact }, fn, { ask = askConfirm } = {}) {
  if (!title || !message) throw new Error('A destructive action needs a title and a message');
  if ((await ask({ title, message, confirmLabel, danger: true, ...(command ? { command } : {}), ...(impact ? { impact } : {}) })) !== true) return false;
  const ran = [];
  try {
    await fn(recording(ran));
  } finally {
    // What did run is shown even when a later call failed.
    if (ran.length) showCommand(title.replace(/\?$/, ''), mergeShown(ran));
  }
  return true;
}

/** `destructiveApi`, noting the kubectl equivalent of each delete that succeeded. */
function recording(ran) {
  return Object.fromEntries(
    Object.keys(destructiveApi).map((method) => [
      method,
      async (...args) => {
        const result = await destructiveApi[method](...args);
        const shown = deleteCommand(method, args, result);
        if (shown) ran.push(shown);
        return result;
      },
    ]),
  );
}

/**
 * Wraps `ask` so the delete question also offers "Stop it instead". Choosing it answers "no" (nothing is
 * deleted) and sets `state.chosen`, for the caller to run the existing stop action.
 */
export function offerStop(ask, state, altLabel = 'Stop it instead') {
  return async (spec) => {
    const answer = await ask({ ...spec, altLabel });
    if (answer === 'alt') {
      state.chosen = true;
      return false;
    }
    return answer;
  };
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

const POWER_NOTE = {
  stop: ['Stop', 'Anything running in the guest is interrupted and the machine stays off until you start it. Its disk is kept.'],
  restart: ['Restart', 'The machine is powered off and on again. Anything held in memory is lost; its disk is kept.'],
};

/** The question to ask before a power action that interrupts a guest; null for the harmless ones. */
export function powerPrompt(action, targets) {
  const known = POWER_NOTE[action];
  if (!known) return null;
  const lost = targets.filter(lostControl).map((t) => t.name);
  const note = lost.length
    ? `${known[1]} FluxVM cannot control ${lost.join(', ')}, so the guest is powered off without a clean shutdown; shut it down from inside first to avoid losing data.`
    : known[1];
  const impact = pageImpact('vms', action, targets);
  return { ...deletePrompt('machine', targets, { verb: known[0], note }), ...(impact ? { impact } : {}) };
}

/** Cordon, uncordon and reboot, saying what happens to the machines already on the node. */
export function hostPrompt(action, targets) {
  const notes = {
    cordon: ['Cordon', 'Nothing new is scheduled there. Machines already on it keep running; use Maintenance to move them.'],
    uncordon: ['Uncordon', 'Machines can be scheduled there again. Check first that nobody is working on it.'],
    reboot: ['Reboot', 'Each node is cordoned, then rebooted without moving anything off it first: every machine and pod on it goes down, and it stays cordoned until you uncordon it.'],
  };
  const [verb, note] = notes[action];
  return deletePrompt('node', targets, { verb, note });
}

const UNFINISHED_BACKUP = /^(pending|running|in ?progress|failed|error)$/i;

/**
 * What restoring backups does, or why it cannot work. Kairon restores in place into the machine the
 * backup came from and refuses unless that machine is Halted. `machines` are the VM rows.
 */
export function backupRestorePlan(targets, machines = []) {
  for (const t of targets) {
    if (UNFINISHED_BACKUP.test(t.status || '')) {
      return { error: `Backup ${t.name} is ${t.status}; only a finished backup can be restored.` };
    }
    const m = machines.find((v) => v.name === t.vm && v.ns === t.ns);
    if (machines.length && !m) return { error: `Machine ${t.ns}/${t.vm} no longer exists, so there is nothing to restore ${t.name} into.` };
    if (m && m.status !== 'Halted') {
      return { error: `Stop ${t.ns}/${t.vm} first: a backup is restored into a halted machine, and it is ${m.status}.` };
    }
  }
  const into = [...new Set(targets.map((t) => `${t.ns}/${t.vm}`))];
  if (into.length < targets.length) return { error: 'Select one backup per machine: each restore replaces the same disks.' };
  const one = targets.length === 1;
  return {
    title: one ? `Restore ${targets[0].name} into ${into[0]}?` : `Restore ${targets.length} backups?`,
    message:
      `The disks of ${into.join(', ')} are replaced with the copy in the backup. Everything written since the backup was taken is lost, ` +
      'and replacing the root disk on FluxVM also deletes the machine’s checkpoints. This cannot be undone.',
    confirmLabel: 'Replace disks',
  };
}

const FINISHED_MIGRATION = /^(succeeded|completed|failed|cancell?ed|aborted)$/i;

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
  // What each call would run, shown in the question before anything is deleted.
  const preview = (method, args) => {
    const all = targets.map((t) => deleteCommand(method, args(t))).filter(Boolean);
    return all.length ? mergeShown(all) : undefined;
  };
  const impact = pageImpact(page, 'delete', targets);
  const plan = (noun, call, opts, command) => ({ ...deletePrompt(noun, targets, opts), run: each(targets, call), ...(command ? { command: preview(...command) } : {}), ...(impact ? { impact } : {}) });
  switch (page) {
    case 'vms': {
      const one = targets.length === 1;
      return {
        ...deletePrompt('machine', targets, {
          note: `The machine${one ? '' : 's'} and ${one ? 'its' : 'their'} local disks (everything written to ${one ? 'it' : 'them'}) are removed, together with ${one ? 'its' : 'their'} checkpoints and snapshots. Volume claims ${one ? 'it uses' : 'they use'} are kept. This cannot be undone. To keep the data, choose Stop it instead.`,
        }),
        run: (d) => deleteMachines(d, targets),
        command: preview('deleteVm', (t) => [nsOf(t), t.name]),
        ...(impact ? { impact } : {}),
      };
    }
    case 'snapshots':
      return plan('snapshot', async (d, t) => {
        const r = await d.deleteSnapshot(nsOf(t), t.name);
        const note = r?.data?.note || r?.note;
        if (note) onNote?.(note);
      }, undefined, ['deleteSnapshot', (t) => [nsOf(t), t.name]]);
    case 'backups':
      return plan('backup', (d, t) => d.deleteBackup(t.name || t.id, t.ns), {
        note: 'It can no longer be restored from. The machine itself is not changed. This cannot be undone.',
      }, ['deleteBackup', (t) => [t.name || t.id, t.ns]]);
    case 'pvcs':
      return plan('disk', (d, t) => d.deletePvc(nsOf(t), t.name), { note: 'The volume and the data on it are removed. This cannot be undone.' }, ['deletePvc', (t) => [nsOf(t), t.name]]);
    case 'images':
      if (targets.some((t) => !t.catalog)) return { error: 'Only catalog images can be deleted here' };
      return plan('catalog image', (d, t) => d.deleteMachineImage(t.name), {
        note: 'It is removed from the catalog and new machines can no longer boot from it. This cannot be undone.',
      }, ['deleteMachineImage', (t) => [t.name]]);
    case 'containers':
      return plan('container', (d, t) => d.deleteContainer(nsOf(t), t.name), { note: 'The container is stopped and removed. Anything it wrote that was not on a volume is lost. This cannot be undone.' }, ['deleteContainer', (t) => [nsOf(t), t.name]]);
    case 'pods':
      return plan('pod', (d, t) => d.deletePod(nsOf(t), t.name), { note: 'Its controller may start a replacement.' }, ['deletePod', (t) => [nsOf(t), t.name]]);
    case 'networks':
      return plan('network', (d, t) => d.deleteNad(nsOf(t), t.name), undefined, ['deleteNad', (t) => [nsOf(t), t.name]]);
    case 'templates':
      if (targets.some((t) => !t.catalog)) return { error: 'Builtin templates cannot be deleted' };
      return plan('template', (d, t) => d.deleteTemplate(t.name), undefined, ['deleteTemplate', (t) => [t.name]]);
    case 'migrations': {
      const done = targets.find((t) => FINISHED_MIGRATION.test(t.status || ''));
      if (done) return { error: `${done.name} is already ${done.status}; there is nothing to cancel.` };
      return plan('migration', (d, t) => d.cancelMigration(nsOf(t), t.vm, t.id || t.name), {
        verb: 'Cancel',
        note: 'The migration is stopped.',
      }, ['cancelMigration', (t) => [nsOf(t), t.vm, t.id || t.name]]);
    }
    case 'schedules':
      return plan('snapshot schedule', (d, t) => d.deleteSnapshotSchedule(t.ns, t.name), { note: 'Existing snapshots are kept.' }, ['deleteSnapshotSchedule', (t) => [t.ns, t.name]]);
    default:
      return null;
  }
}
