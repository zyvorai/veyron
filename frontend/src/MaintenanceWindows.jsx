import { useCallback, useEffect, useState } from 'react';
import { CalendarClock } from 'lucide-react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { canMutate, normRole } from './roles.js';
import { PageHero } from './PageHero.jsx';
import {
  WINDOW_NOTE, calendarRows, groupByDay, modeInfo, policyFields, scopeText, whenText, windowBody, windowFields, windowToInput,
} from './changeApprovals.js';
import './maintenance.css';

const fmt = (iso) => {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString();
};

/** Maintenance windows: when disruptive changes are meant to happen, and whether the API enforces it. */
export function MaintenanceWindowsPage({ role, onToast }) {
  const mutate = canMutate(role);
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ data: null, err: '', busy: true });
  const [checked, setChecked] = useState(null);

  const load = useCallback(async () => {
    try {
      setState({ data: await api.listMaintenanceWindows(), err: '', busy: false });
    } catch (e) {
      setState((s) => ({ ...s, err: e.message || String(e), busy: false }));
    }
  }, []);

  useEffect(() => {
    load();
    const t = setInterval(load, 30_000);
    return () => clearInterval(t);
  }, [load]);

  const fail = (e) => onToast?.(e.message || String(e), true);

  const create = async () => {
    const form = await askForm({
      title: 'New maintenance window',
      message: 'A change is allowed when no enabled window covers it, or a covering window is open. Nothing is refused unless the policy is enforce.',
      confirmLabel: 'Create window',
      fields: windowFields(),
    });
    if (!form) return;
    try {
      await api.createMaintenanceWindow(windowBody(form));
      await load();
      onToast?.(`Window ${form.name} created`);
    } catch (e) {
      fail(e);
    }
  };

  const toggle = async (w) => {
    try {
      await api.updateMaintenanceWindow(w.name, windowToInput(w, !w.enabled));
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const remove = async (w) => {
    try {
      const done = await confirmDestroy(
        { title: `Delete window ${w.name}?`, message: 'Changes it covered are no longer tied to it.', confirmLabel: 'Delete window' },
        (d) => d.deleteMaintenanceWindow(w.name),
      );
      if (done) await load();
    } catch (e) {
      fail(e);
    }
  };

  const setPolicy = async (mode) => {
    const form = await askForm({
      title: mode === 'enforce' ? 'Enforce maintenance windows' : 'Back to advisory',
      message: mode === 'enforce'
        ? 'Stop, delete, migrate, restore and fence will answer 409 outside a window that covers the machine. Machines no window covers are not affected.'
        : 'Nothing will be refused any more; calls outside a window only carry a warning.',
      confirmLabel: 'Continue',
      fields: policyFields(mode),
    });
    if (!form) return;
    try {
      const done = await confirmDestroy(
        { title: `Set the window policy to ${mode}?`, message: modeInfo(mode).text, confirmLabel: `Set ${mode}` },
        (d) => d.setWindowPolicy(mode),
      );
      if (done) await load();
    } catch (e) {
      fail(e);
    }
  };

  const check = async () => {
    const form = await askForm({
      title: 'Is a change allowed now?',
      message: 'Leave a field empty to ignore it. Labels as k=v,k=v.',
      confirmLabel: 'Check',
      fields: [
        { name: 'namespace', label: 'Machine namespace', required: false },
        { name: 'node', label: 'Node', required: false },
        { name: 'label', label: 'Labels', required: false },
      ],
    });
    if (!form) return;
    try {
      setChecked(await api.checkMaintenanceWindow(form));
    } catch (e) {
      fail(e);
    }
  };

  const { data, err, busy } = state;
  const rows = calendarRows(data?.windows);
  const mode = modeInfo(data?.mode);
  const days = groupByDay(rows);
  return (
    <div className="chapter-page mt-page">
      <PageHero
        kicker="Operations"
        title="Maintenance windows"
        lede="When stop, delete, migrate, restore and fence are meant to happen. Advisory by default; an admin can make the API refuse them outside a window."
        onRefresh={load}
        busy={busy}
      />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <section className="mt-card">
          <h3><CalendarClock size={16} /> Policy <span className={`badge-pill ${mode.tone}`}>{mode.label}</span></h3>
          <p className="mt-hint">{mode.text} {WINDOW_NOTE}</p>
          <div className="acts">
            <button type="button" className="btn sm" disabled={!mutate} onClick={create}>New window…</button>
            <button type="button" className="btn sm secondary" onClick={check}>Is a change allowed now?</button>
            {admin && data?.mode !== 'enforce' && <button type="button" className="btn sm secondary" onClick={() => setPolicy('enforce')}>Enforce…</button>}
            {admin && data?.mode === 'enforce' && <button type="button" className="btn sm secondary" onClick={() => setPolicy('advisory')}>Back to advisory…</button>}
          </div>
          {!admin && <p className="mt-hint">Only an admin can change windows or the policy.</p>}
          {checked && (
            <p>
              <span className={`badge-pill ${checked.decision.allowed ? 'ok' : 'warn'}`}>{checked.decision.allowed ? 'Allowed' : 'Outside a window'}</span>{' '}
              {checked.decision.reason}{checked.decision.wouldBlock ? ' It would be refused.' : ''}
            </p>
          )}
        </section>
        {days.length > 0 && (
          <section className="mt-card">
            <h3>Coming up</h3>
            {rows.filter((r) => r.openNow).map((r) => (
              <p key={r.window.name}><span className="badge-pill ok">Open now</span> <b>{r.window.name}</b> until {fmt(r.current.endsAt)}</p>
            ))}
            {days.map((d) => (
              <div key={d.label}>
                <h4>{d.label}</h4>
                <ul>
                  {d.rows.map((r) => (
                    <li key={r.window.name}><b>{r.window.name}</b> {fmt(r.next.startsAt)} to {fmt(r.next.endsAt)}</li>
                  ))}
                </ul>
              </div>
            ))}
          </section>
        )}
        {rows.length === 0 && !busy && <section className="mt-card"><p className="mt-hint">No maintenance windows. Without one, nothing restricts any change.</p></section>}
        {rows.length > 0 && (
          <section className="mt-card">
            <h3>Windows</h3>
            <table className="mt-table">
              <thead><tr><th>Name</th><th>When</th><th>Covers</th><th>State</th><th /></tr></thead>
              <tbody>
                {rows.map((r) => (
                  <tr key={r.window.name}>
                    <td className="mono">{r.window.name}{r.window.description ? <div className="mt-hint">{r.window.description}</div> : null}</td>
                    <td>{whenText(r.window)}</td>
                    <td>{scopeText(r.window.scope)}</td>
                    <td>
                      {!r.window.enabled ? <span className="badge-pill info">Off</span> : r.openNow ? <span className="badge-pill ok">Open now</span> : <span className="badge-pill info">Closed</span>}
                    </td>
                    <td>
                      {admin && (
                        <>
                          <button type="button" className="btn sm secondary" onClick={() => toggle(r.window)}>{r.window.enabled ? 'Turn off' : 'Turn on'}</button>{' '}
                          <button type="button" className="btn sm secondary" onClick={() => remove(r.window)}>Delete…</button>
                        </>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>
        )}
      </div>
    </div>
  );
}
