// Carries out one remedy action. Anything that interrupts a guest or removes something asks first.
// Resolves to what to tell the user, or null when they cancelled. Errors are thrown, never swallowed.

import { api, unwrap } from './api.js';
import { askConfirm, askForm } from './dialogCore.js';
import { confirmDestroy, deletePlan, deletePrompt, hostPrompt } from './destructive.js';
import { scheduleAction } from './snapshotSchedules.js';
import { migrationReport } from './migration.js';

export const POWER_CYCLE_TEXT = {
  qmp: 'FluxVM cannot talk to this machine, so it is powered off without a clean shutdown and started again. Anything not yet written to disk can be lost, and it is unreachable until it has booted. Its disk is kept.\n\nTo avoid that, cancel, shut the guest down from inside it (for example over SSH), then power-cycle.',
  error: 'The machine is powered off and started again. Anything running in it is interrupted and anything held only in memory is lost. Its disk is kept.',
};

const NAME_RE = /^[a-z0-9]([a-z0-9.-]{0,251}[a-z0-9])?$/;
const kubeName = (v) => (NAME_RE.test(String(v).trim()) ? null : 'Lowercase letters, digits, dots and dashes');

/** Ask for S3 keys and store them as a labelled Secret. Returns { namespace, name } or null. */
export async function addS3Credentials({ namespace = 'default' } = {}, { client = api, form = askForm } = {}) {
  const v = await form({
    title: 'Add S3 credentials',
    message: 'Stored as a new Secret in the machine’s namespace, labelled so Kairon may read it. Anyone who can read Secrets there can read these keys. Use keys that can only reach the backup bucket. An existing Secret is never changed.',
    confirmLabel: 'Save Secret',
    fields: [
      { name: 'namespace', label: 'Namespace of the machine', defaultValue: namespace, validate: kubeName },
      { name: 'name', label: 'New Secret name', defaultValue: 'backup-s3', validate: kubeName },
      { name: 'access', label: 'Access key ID' },
      { name: 'secret', label: 'Secret access key', type: 'password' },
    ],
  });
  if (!v) return null;
  const ref = { namespace: v.namespace.trim(), name: v.name.trim() };
  await client.createBackupCredentials({ ...ref, access_key_id: v.access.trim(), secret_access_key: v.secret.trim() });
  return ref;
}

export async function runRemedy(action, { client = api, ask = askConfirm, form = askForm, destroy = confirmDestroy, go = (hash) => { window.location.hash = hash; } } = {}) {
  const { ns, vm } = action;
  switch (action.id) {
    case 'open':
      go(action.hash);
      return '';
    case 'take-snapshot': {
      const r = unwrap(await client.createSnapshot(ns, vm));
      return r?.message || `Snapshot of ${vm} requested`;
    }
    case 'start-vm':
      await client.vmAction(ns, vm, 'start');
      return `Start requested for ${vm}`;
    case 'power-cycle': {
      const ok = await ask({ title: `Power-cycle ${vm}?`, message: POWER_CYCLE_TEXT[action.why] || POWER_CYCLE_TEXT.error, confirmLabel: 'Power-cycle', danger: true });
      if (!ok) return null;
      const r = unwrap(await client.vmAction(ns, vm, 'restart'));
      return r?.in_progress ? `Restarting ${vm}…; it powers on again once it has stopped` : `${vm} was restarted`;
    }
    case 'retry-backup':
      await client.createBackup({ vm_name: vm, namespace: ns });
      return `New backup of ${vm} requested; the failed record is still listed`;
    case 'delete-record': {
      let note = '';
      const plan = deletePlan(action.page, [action.row], { onNote: (n) => { note = n; } });
      if (!plan || plan.error) throw new Error(plan?.error || 'This cannot be deleted from here');
      if (!(await destroy(plan, plan.run))) return null;
      return note || `Deleted ${action.row.name}`;
    }
    case 'cancel-migration': {
      const plan = deletePlan('migrations', [action.row]);
      if (!(await destroy(plan, plan.run))) return null;
      return 'Cancellation requested';
    }
    case 'retry-migration': {
      const ok = await ask({
        title: `Migrate ${vm} again?`,
        message: 'Kairon creates a new migration. It moves the machine live when it can; otherwise it may stop the machine and start it on the other node.',
        confirmLabel: 'Migrate',
      });
      if (!ok) return null;
      const started = unwrap(await client.vmAction(ns, vm, 'migrate'));
      const list = await client.vmMigrations(ns, vm).catch(() => null);
      const seen = (list || []).find((m) => (m.metadata?.name || m.name) === started?.migration);
      const report = migrationReport(vm, seen);
      if (report.error) throw new Error(report.message);
      return report.message;
    }
    case 'uncordon':
      if (!(await ask(hostPrompt('uncordon', [{ name: action.node }])))) return null;
      await client.uncordonNode(action.node);
      return `${action.node} uncordoned`;
    case 'run-schedule':
      await client.snapshotScheduleAction(action.row.ns, action.row.name, scheduleAction('run'));
      return `Run of ${action.row.name} requested`;
    case 'pause-schedule':
      await client.snapshotScheduleAction(action.row.ns, action.row.name, scheduleAction('pause'));
      return `${action.row.name} paused`;
    case 'resume-schedule':
      await client.snapshotScheduleAction(action.row.ns, action.row.name, scheduleAction('unpause'));
      return `${action.row.name} resumed`;
    case 'resolve-alert':
      await client.resolveAlert(action.alertId);
      return 'Hidden until it happens again';
    case 's3-credentials': {
      const ref = await addS3Credentials({ namespace: action.namespace }, { client, form });
      return ref ? `Secret ${ref.namespace}/${ref.name} saved` : null;
    }
    case 'retry-import': {
      const prompt = deletePrompt('failed import', [action.row], {
        verb: 'Retry',
        note: 'The failed machine is deleted and created again from the same settings. Anything on its disk is discarded.',
      });
      if (!(await destroy(prompt, (d) => d.retryImport(action.row.ns, action.row.name)))) return null;
      return `Import of ${action.row.name} started again`;
    }
    default:
      throw new Error(`Unknown action ${action.id}`);
  }
}
