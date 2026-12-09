import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { SCHEDULE_NOTE, describeSchedule, machineChoices, offsetOf, scheduleBody, scheduleFields } from './powerSchedules.js';

/** Scheduled start and stop of machines. Changing them needs write access. */
export function PowerSchedules({ role, machines = [], onToast }) {
  const [state, setState] = useState({ schedules: null, error: '' });
  const canEdit = ['admin', 'write'].includes(normRole(role));

  const load = useCallback(async () => {
    try {
      const r = await api.listPowerSchedules();
      setState({ schedules: r.schedules || [], error: '' });
    } catch (e) {
      setState({ schedules: null, error: e.message || String(e) });
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const create = async () => {
    const form = await askForm({
      title: 'Schedule power',
      message: SCHEDULE_NOTE,
      confirmLabel: 'Create schedule',
      fields: scheduleFields(machineChoices(machines)),
    });
    if (!form) return;
    try {
      await api.createPowerSchedule(scheduleBody(form, offsetOf(new Date())));
      await load();
      onToast?.('Schedule created');
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const toggle = async (s) => {
    try {
      await api.setPowerScheduleEnabled(s.namespace, s.id, !s.enabled);
      await load();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const remove = async (s) => {
    try {
      const done = await confirmDestroy(
        { title: 'Delete this schedule?', message: `${describeSchedule(s)}. The machine is left as it is.` },
        (d) => d.deletePowerSchedule(s.namespace, s.id),
      );
      if (done) await load();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const { schedules, error } = state;
  return (
    <section className="page-snap-banner" aria-label="Power schedules">
      <div className="snap-banner info">
        <b>Power schedules</b>
        {error && <p role="alert">Couldn’t load schedules. {error}</p>}
        {!error && schedules === null && <p>Loading…</p>}
        {schedules?.length === 0 && <p>No power schedules. {SCHEDULE_NOTE}</p>}
        {schedules?.map((s) => (
          <div key={`${s.namespace}/${s.id}`}>
            <p>
              {describeSchedule(s)}
              {s.enabled ? '' : '. Paused'}
              {s.last_result ? `. Last run: ${s.last_result}` : ''}
            </p>
            {canEdit && (
              <div className="snap-banner-acts">
                <button type="button" className="btn sm secondary" onClick={() => toggle(s)}>
                  {s.enabled ? 'Pause' : 'Resume'}
                </button>
                <button type="button" className="btn sm secondary" onClick={() => remove(s)}>
                  Delete schedule
                </button>
              </div>
            )}
          </div>
        ))}
        {canEdit ? (
          <div className="snap-banner-acts">
            <button type="button" className="btn sm secondary" onClick={create}>
              New power schedule
            </button>
          </div>
        ) : (
          <small>Only a user with write access can add or remove power schedules.</small>
        )}
      </div>
    </section>
  );
}
