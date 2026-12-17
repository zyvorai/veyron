import { useCallback, useEffect, useState } from 'react';
import { Target } from 'lucide-react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { askForm } from './dialogCore.js';
import { normRole } from './roles.js';
import {
  SLA_NOTE, WINDOWS, breachRows, budgetText, burnText, coverageLine, downtimeText, rowsFor, shortWindows, targetsBody, targetsFields,
} from './sla.js';
import './maintenance.css';

const SCOPES = [
  ['tenants', 'Tenants'],
  ['groups', 'Machine groups'],
  ['machines', 'Machines'],
];

/** Availability per tenant, group and machine from the Time Machine recording, with coverage and error-budget burn. */
export function SlaPage({ role, onToast }) {
  const admin = normRole(role) === 'admin';
  const [report, setReport] = useState(null);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState(false);
  const [scope, setScope] = useState('groups');
  const [window_, setWindow] = useState('7d');

  const load = useCallback(async () => {
    setBusy(true);
    try {
      setReport(await api.slaReport());
      setErr('');
    } catch (e) {
      setReport(null);
      setErr(e.message || String(e));
    } finally {
      setBusy(false);
    }
  }, []);
  useEffect(() => {
    load();
  }, [load]);

  const editTargets = async () => {
    const form = await askForm({
      title: 'SLA targets',
      message: 'A target is a percentage above 50 and below 100. A group or tenant without its own uses the default; machines use the default.',
      confirmLabel: 'Save targets',
      fields: targetsFields(report?.targets),
    });
    if (!form) return;
    try {
      await api.saveSlaTargets(targetsBody(form));
      await load();
      onToast?.('SLA targets saved');
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const short = report ? shortWindows(report) : [];
  const rows = report ? rowsFor(report[scope]) : [];
  const breaches = report ? breachRows(report) : [];

  return (
    <div className="chapter-page mt-page">
      <PageHero kicker="Operations" title="SLA" lede={SLA_NOTE} onRefresh={load} busy={busy} />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        {!report && !err && <p className="mt-hint">Loading…</p>}
        {report && (
          <>
            <section className="mt-card">
              <h3><Target size={16} /> The recording</h3>
              <p>{report.recorder.summary}</p>
              <p className="mt-hint">{report.windows.map(coverageLine).join(' · ')}</p>
              {short.length > 0 && (
                <p role="alert" className="mt-hint">
                  The recording is shorter than the {short.join(', ')} window{short.length === 1 ? '' : 's'}: the time before it is no data, not up and not down. Retention is set with VEYRON_TIMELINE_RETENTION_HOURS.
                </p>
              )}
              {report.notes.map((n, i) => <p key={i} className="mt-hint">{n}</p>)}
            </section>

            <section className="mt-card" aria-label="Availability">
              <div className="snap-banner-acts">
                {SCOPES.map(([id, label]) => (
                  <button key={id} type="button" className={`btn sm ${scope === id ? '' : 'secondary'}`} aria-pressed={scope === id} onClick={() => setScope(id)}>
                    {label}{id === 'machines' && report.machinesTotal > report.machines.length ? ` (${report.machines.length} of ${report.machinesTotal})` : ''}
                  </button>
                ))}
                <select aria-label="Window for budget and burn" value={window_} onChange={(e) => setWindow(e.target.value)}>
                  {WINDOWS.map((w) => <option key={w} value={w}>{w}</option>)}
                </select>
              </div>
              {rows.length === 0 && <p className="mt-hint">{scope === 'machines' ? 'No machine appears in the recording yet.' : `No ${scope} to show. ${scope === 'groups' ? 'Create one under Compute > Machine groups.' : 'Tenants are under Security > Tenants.'}`}</p>}
              {rows.length > 0 && (
                <table className="mt-table">
                  <thead>
                    <tr>
                      <th>{scope === 'machines' ? 'Machine' : scope === 'groups' ? 'Group' : 'Tenant'}</th>
                      <th>Target</th>
                      {WINDOWS.map((w) => <th key={w}>{w}</th>)}
                      <th>Budget used ({window_})</th>
                      <th>Burn ({window_})</th>
                      <th>Down ({window_})</th>
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map((r) => {
                      const sel = r.cells.find((c) => c.window === window_)?.score;
                      return (
                        <tr key={r.key}>
                          <td className="mono">{r.name}{r.machines > 0 && scope !== 'machines' ? <span className="mt-hint"> ({r.machines} machine{r.machines === 1 ? '' : 's'})</span> : null}</td>
                          <td>{r.target}</td>
                          {r.cells.map((c) => (
                            <td key={c.window}>
                              <b>{c.value}</b> <span className={`badge-pill ${c.status.tone}`}>{c.status.label}</span>
                              <div className="mt-hint">{c.coverage}</div>
                            </td>
                          ))}
                          <td>{budgetText(sel)}</td>
                          <td>{burnText(sel)}</td>
                          <td>{downtimeText(sel)}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
            </section>

            <section className="mt-card" aria-label="Breaches">
              <h3>Breaches</h3>
              {breaches.length === 0 && <p className="mt-hint">Nothing with enough coverage is below its target.</p>}
              {breaches.length > 0 && (
                <table className="mt-table">
                  <thead><tr><th>What</th><th>Window</th><th>Available</th><th>Target</th><th>Coverage</th><th>Burn</th><th>Budget used</th></tr></thead>
                  <tbody>
                    {breaches.map((b) => (
                      <tr key={b.key} className="bad"><td><span className="mono">{b.name}</span> <span className="mt-hint">({b.scope})</span></td><td>{b.window}</td><td>{b.available}</td><td>{b.target}</td><td>{b.coverage}</td><td>{b.burn}</td><td>{b.budget}</td></tr>
                    ))}
                  </tbody>
                </table>
              )}
              <p className="mt-hint">Figures over a window that is less than half covered are never judged. Burn is unavailability divided by what the target allows: 1× is exactly on target.</p>
            </section>

            <section className="mt-card" aria-label="Targets">
              <h3>Targets</h3>
              <p>Default {report.targets.default}%.
                {Object.keys(report.targets.groups).length > 0 && <> Groups: {Object.entries(report.targets.groups).map(([k, v]) => `${k} ${v}%`).join(', ')}.</>}
                {Object.keys(report.targets.tenants).length > 0 && <> Tenants: {Object.entries(report.targets.tenants).map(([k, v]) => `${k} ${v}%`).join(', ')}.</>}
              </p>
              <div className="snap-banner-acts">
                {admin && <button type="button" className="btn sm secondary" onClick={editTargets}>Edit targets</button>}
              </div>
              {!admin && <p className="mt-hint">Only an admin can change targets.</p>}
            </section>
            <p className="mt-hint">{report.basis}</p>
            <p className="mt-hint">Verification: computed from recorded frames and unit tested with fixed clocks; the figures on a live cluster are only as long as the recorder has been running.</p>
          </>
        )}
      </div>
    </div>
  );
}
