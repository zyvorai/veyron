import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { backupChoices } from './backups.js';
import { SCHEDULE_NOTE, retentionText, scheduleBody, scheduleFields } from './backupSchedules.js';
import { addS3Credentials } from './remedyRun.js';
import { STEPS } from './remedies.js';
import { Steps } from './RemedyPanel.jsx';

/** Backup schedules, above the list of backups. Changing them needs the admin role. */
export function BackupSchedules({ role, machines = [], onToast }) {
  const [state, setState] = useState({ schedules: null, missing: [], error: '' });
  const admin = normRole(role) === 'admin';

  const load = useCallback(async () => {
    try {
      const r = await api.listBackupSchedules();
      setState({ schedules: r.schedules || [], missing: r.prerequisites?.missing || [], error: '' });
    } catch (e) {
      setState({ schedules: null, missing: [], error: e.message || String(e) });
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const create = async () => {
    const form = await askForm({
      title: 'Schedule backups',
      message: SCHEDULE_NOTE,
      confirmLabel: 'Create schedule',
      // A picker with nothing chosen: a schedule must not land on whichever machine is listed first.
      fields: scheduleFields('').map((f) => (f.name === 'target' && machines.length
        ? { ...f, label: 'Which machine?', options: backupChoices(machines.map((m) => { const [ns, name] = m.split('/'); return { ns, name }; })) }
        : f)),
    });
    if (!form) return;
    try {
      const made = await api.createBackupSchedule(scheduleBody(form));
      await load();
      onToast?.(`Schedule ${made.name} created`);
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const addCredentials = async () => {
    try {
      const ref = await addS3Credentials({ namespace: machines[0]?.split('/')[0] || 'default' });
      if (!ref) return;
      onToast?.(`Secret ${ref.namespace}/${ref.name} saved; name it in the schedule`);
      await load();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const remove = async (s) => {
    try {
      const done = await confirmDestroy(
        {
          title: `Delete schedule ${s.name}?`,
          message: 'No further backups are taken. Backups already made stay, and are no longer pruned.',
        },
        (d) => d.deleteBackupSchedule(s.namespace, s.name),
      );
      if (done) await load();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const { schedules, missing, error } = state;
  return (
    <section className="page-snap-banner" aria-label="Backup schedules">
      <div className="snap-banner info">
        <b>Backup schedules</b>
        {error && <p role="alert">Couldn’t load schedules. {error}</p>}
        {!error && schedules === null && <p>Loading…</p>}
        {missing.map((m) => (
          <p key={m} role="alert">Not ready: {m}</p>
        ))}
        {missing.some((m) => /cbt/i.test(m)) && <Steps steps={[STEPS.cbt]} />}
        {schedules?.length === 0 && <p>No schedules. {SCHEDULE_NOTE}</p>}
        {schedules?.map((s) => (
          <div key={`${s.namespace}/${s.name}`}>
            <p>
              <span className="mono">{s.namespace}/{s.name}</span>: every {s.every} to bucket {s.bucket}, keeps{' '}
              {retentionText(s.retention)}. Last backup {s.last_backup || 'none yet'}
              {s.suspended ? '. Suspended' : ''}
              {s.machines.length === 0 ? '. Kairon has not reported a machine for it yet' : ''}
            </p>
            {s.problems.map((p) => (
              <p key={p} role="alert">{p}</p>
            ))}
            {admin && (
              <button type="button" className="btn sm secondary" onClick={() => remove(s)}>
                Delete schedule
              </button>
            )}
          </div>
        ))}
        {admin ? (
          <div className="snap-banner-acts">
            <button type="button" className="btn sm secondary" onClick={create}>
              New schedule
            </button>
            <button type="button" className="btn sm secondary" onClick={addCredentials}>
              Add S3 credentials
            </button>
          </div>
        ) : (
          <small>Only an admin can add or remove schedules.</small>
        )}
      </div>
    </section>
  );
}
