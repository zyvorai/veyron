import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { normRole } from './roles.js';
import {
  APPLY_NOTE, PATCH_NOTE, UPGRADE_NOTE, checkRows, inventoryHeadline, inventoryRows, leftOutLabel, planHeadline,
  planRequest, upgradeQuery, verdictInfo,
} from './patchCenter.js';
import './maintenance.css';

const TABS = [['inventory', 'Inventory'], ['plan', 'Plan'], ['upgrade', 'Upgrade pre-check']];

/** Operations > Patch Center. Plan-only: nothing here installs a patch. */
export function PatchCenterPage({ role, onToast }) {
  const canWrite = ['admin', 'write'].includes(normRole(role));
  const [tab, setTab] = useState('inventory');
  const [status, setStatus] = useState(null);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState('');
  const [plan, setPlan] = useState(null);
  const [report, setReport] = useState(null);
  const [form, setForm] = useState({
    namespace: '', securityOnly: false, allowWithoutSnapshot: false, maxConcurrency: '2',
    windowDays: '', windowStart: '', windowMinutes: '120', windowTimezone: 'UTC',
    component: 'k3s', target: '', backupHours: '24',
  });
  const set = (k) => (e) => setForm((f) => ({ ...f, [k]: e.target.type === 'checkbox' ? e.target.checked : e.target.value }));
  const fail = (e) => onToast?.(e.message || String(e), true);

  const load = useCallback(async () => {
    try {
      setStatus(await api.patchStatus(''));
      setErr('');
    } catch (e) {
      setStatus(null);
      setErr(e.message || String(e));
    }
  }, []);
  useEffect(() => {
    load();
  }, [load]);

  const check = async (row) => {
    setBusy(row.key);
    try {
      await api.patchCheck(row.namespace, row.name);
      await load();
      onToast?.(`Read ${row.machine}`);
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const makePlan = async () => {
    setBusy('plan');
    try {
      setPlan(await api.patchPlan(planRequest(form)));
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const runUpgrade = async () => {
    setBusy('upgrade');
    try {
      setReport(await api.upgradeCheck(upgradeQuery(form)));
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const rows = inventoryRows(status);
  return (
    <div className="chapter-page mt-page">
      <PageHero kicker="Operations" title="Patch Center" lede={PATCH_NOTE} onRefresh={load} busy={busy !== ''} />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <div className="snap-banner-acts" role="tablist" aria-label="Patch Center sections">
          {TABS.map(([id, label]) => (
            <button key={id} type="button" role="tab" aria-selected={tab === id} className={`btn sm ${tab === id ? '' : 'secondary'}`} onClick={() => setTab(id)}>{label}</button>
          ))}
        </div>

        {tab === 'inventory' && (
          <section className="mt-card" aria-label="Patch inventory">
            {status === null && !err && <p className="mt-hint">Loading…</p>}
            {status && <p>{inventoryHeadline(status)}</p>}
            {status && rows.length === 0 && <p className="mt-hint">No machines.</p>}
            {rows.length > 0 && (
              <table className="mt-table">
                <thead><tr><th>Machine</th><th>Phase</th><th>Node</th><th>OS</th><th>Patch state</th><th>Detail</th><th>Rollback</th><th /></tr></thead>
                <tbody>
                  {rows.map((r) => (
                    <tr key={r.key}>
                      <td className="mono">{r.machine}</td><td>{r.phase}</td><td>{r.node}</td><td>{r.family}</td>
                      <td><span className={`badge-pill ${r.state.tone}`}>{r.state.label}</span></td>
                      <td>{r.detail}</td><td>{r.rollback}</td>
                      <td>{canWrite && r.patchable && (
                        <button type="button" className="btn sm secondary" disabled={busy === r.key} onClick={() => check(r)}>{busy === r.key ? 'Reading…' : 'Read guest'}</button>
                      )}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
            <p className="mt-hint">{status?.capabilities?.guest_read?.note}</p>
            {!canWrite && <p className="mt-hint">Only a user with write access can read a guest or make a plan.</p>}
          </section>
        )}

        {tab === 'plan' && (
          <section className="mt-card" aria-label="Patch plan">
            <div className="mt-form">
              <label>Namespace (empty for all)<input value={form.namespace} onChange={set('namespace')} /></label>
              <label>Machines at once<input value={form.maxConcurrency} onChange={set('maxConcurrency')} /></label>
              <label><input type="checkbox" checked={form.securityOnly} onChange={set('securityOnly')} /> Security updates only</label>
              <label><input type="checkbox" checked={form.allowWithoutSnapshot} onChange={set('allowWithoutSnapshot')} /> Include machines with no rollback point</label>
              <label>Window days (e.g. sat, sun)<input value={form.windowDays} onChange={set('windowDays')} /></label>
              <label>Window start (HH:MM)<input value={form.windowStart} onChange={set('windowStart')} /></label>
              <label>Window length (minutes)<input value={form.windowMinutes} onChange={set('windowMinutes')} /></label>
              <label>Time zone<input value={form.windowTimezone} onChange={set('windowTimezone')} /></label>
            </div>
            <div className="snap-banner-acts">
              {canWrite && <button type="button" className="btn sm secondary" disabled={busy === 'plan'} onClick={makePlan}>{busy === 'plan' ? 'Planning…' : 'Make plan'}</button>}
              <button type="button" className="btn sm secondary" disabled title={APPLY_NOTE}>Apply (not implemented)</button>
            </div>
            <p className="mt-hint" role="note">{APPLY_NOTE}</p>
            {plan && <PlanView plan={plan} />}
          </section>
        )}

        {tab === 'upgrade' && (
          <section className="mt-card" aria-label="Upgrade pre-check">
            <p className="mt-hint">{UPGRADE_NOTE}</p>
            <div className="mt-form">
              <label>Component
                <select value={form.component} onChange={set('component')}>
                  <option value="k3s">k3s</option><option value="kairon">Kairon</option><option value="veyron">Veyron</option>
                </select>
              </label>
              <label>Target version (optional)<input value={form.target} onChange={set('target')} placeholder="v1.32.1+k3s1" /></label>
              <label>Newest backup younger than (hours)<input value={form.backupHours} onChange={set('backupHours')} /></label>
            </div>
            <div className="snap-banner-acts">
              <button type="button" className="btn sm secondary" disabled={busy === 'upgrade'} onClick={runUpgrade}>{busy === 'upgrade' ? 'Checking…' : 'Run checks'}</button>
            </div>
            {report && <UpgradeView report={report} />}
          </section>
        )}
      </div>
    </div>
  );
}

function PlanView({ plan }) {
  return (
    <div aria-label="Plan result">
      <p>{planHeadline(plan)}</p>
      {plan.window && <p className="mt-hint">Window hint: {plan.window}. {plan.window_note}</p>}
      {plan.waves.map((w) => (
        <div key={w.index}>
          <h4>Wave {w.index}</h4>
          <p className="mt-hint">{w.gate}</p>
          <table className="mt-table">
            <thead><tr><th>Machine</th><th>Node</th><th>Updates</th><th>Security</th><th>Rollback</th><th>Steps</th></tr></thead>
            <tbody>
              {w.machines.map((m) => (
                <tr key={`${m.namespace}/${m.name}`}>
                  <td className="mono">{m.namespace}/{m.name}</td><td>{m.node || '—'}</td><td>{m.updates}</td><td>{m.security_updates ?? 'unknown'}</td><td>{m.rollback}</td>
                  <td><ol>{m.steps.map((s) => <li key={s.n}>{s.title}</li>)}</ol>{m.warnings.map((x) => <div key={x} className="mt-hint">{x}</div>)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ))}
      {plan.left_out.length > 0 && (
        <>
          <h4>Left out</h4>
          <table className="mt-table">
            <thead><tr><th>Machine</th><th>Why</th><th>Detail</th></tr></thead>
            <tbody>
              {plan.left_out.map((l) => (
                <tr key={`${l.namespace}/${l.name}`}><td className="mono">{l.namespace}/{l.name}</td><td>{leftOutLabel(l.code)}</td><td>{l.reason}</td></tr>
              ))}
            </tbody>
          </table>
        </>
      )}
      <p className="mt-hint">{plan.verification}</p>
    </div>
  );
}

function UpgradeView({ report }) {
  const v = verdictInfo(report.verdict);
  return (
    <div aria-label="Upgrade pre-check result">
      <p><span className={`badge-pill ${v.tone}`}>{v.label}</span> {report.summary}</p>
      <table className="mt-table">
        <thead><tr><th>Check</th><th>Result</th><th>Why</th><th>Numbers</th></tr></thead>
        <tbody>
          {checkRows(report).map((r) => (
            <tr key={r.key}><td>{r.title}</td><td><span className={`badge-pill ${r.status.tone}`}>{r.status.label}</span></td><td>{r.reason}</td><td className="mono">{r.numbers}</td></tr>
          ))}
        </tbody>
      </table>
      {report.skipped?.length > 0 && <p className="mt-hint">Not applicable: {report.skipped.map((s) => `${s.id} (${s.reason})`).join('; ')}.</p>}
      <p className="mt-hint">{report.verification}</p>
    </div>
  );
}
