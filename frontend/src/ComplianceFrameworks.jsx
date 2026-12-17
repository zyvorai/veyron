import { useCallback, useEffect, useState } from 'react';
import { ClipboardCheck } from 'lucide-react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { downloadText } from './fleetReports.js';
import {
  FRAMEWORKS, FW_NOTE, VERIFY_NOTE, evidenceLines, runFileName, scoreText, sortControls, statusInfo, summaryLines, waiverBody, waiverFields,
} from './complianceFw.js';
import './maintenance.css';

/** PCI DSS, HIPAA and SOC 2 technical-controls checks, with history, export and waivers. Not an audit. */
export function ComplianceFrameworksPage({ role, onToast }) {
  const canRun = ['admin', 'write'].includes(normRole(role));
  const admin = normRole(role) === 'admin';
  const [fw, setFw] = useState(FRAMEWORKS[0][0]);
  const [def, setDef] = useState(null);
  const [run, setRun] = useState(null);
  const [history, setHistory] = useState([]);
  const [waivers, setWaivers] = useState([]);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState('');

  const load = useCallback(async (id) => {
    setBusy('load');
    try {
      const [d, h, w] = await Promise.all([api.complianceFramework(id), api.complianceRuns(id), api.complianceWaivers()]);
      setDef(d);
      setHistory(h.runs || []);
      setWaivers((w.waivers || []).filter((x) => x.framework === id));
      const newest = (h.runs || [])[0];
      setRun(newest ? await api.complianceRun(newest.id) : null);
      setErr('');
    } catch (e) {
      setErr(e.message || String(e));
    } finally {
      setBusy('');
    }
  }, []);
  useEffect(() => {
    load(fw);
  }, [fw, load]);

  const fail = (e) => onToast?.(e.message || String(e), true);

  const runNow = async () => {
    setBusy('run');
    try {
      setRun(await api.runCompliance(fw));
      await load(fw);
      onToast?.('Check finished and stored.');
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const open = async (id) => {
    try {
      setRun(await api.complianceRun(id));
    } catch (e) {
      fail(e);
    }
  };

  const exportCsv = async () => {
    try {
      downloadText(runFileName(run, 'csv'), await api.complianceRunCsv(run.id), 'text/csv;charset=utf-8');
    } catch (e) {
      fail(e);
    }
  };

  const waive = async (c) => {
    const form = await askForm({
      title: `Waive ${c.id}?`,
      message: `${c.title}. A waiver records that the failure is accepted, by whom and until when. The control stays Fail; it is left out of the score while the waiver lasts, and the change is written to the audit log.`,
      confirmLabel: 'Record waiver',
      fields: waiverFields(c.id),
    });
    if (!form) return;
    try {
      await api.createComplianceWaiver(waiverBody(form, fw, c.id));
      await load(fw);
    } catch (e) {
      fail(e);
    }
  };

  const revoke = async (w) => {
    try {
      const done = await confirmDestroy(
        { title: `Revoke the waiver for ${w.control}?`, message: 'The control counts in the score again from the next run. The revoke is written to the audit log.' },
        (d) => d.revokeComplianceWaiver(w.id),
      );
      if (done) await load(fw);
    } catch (e) {
      fail(e);
    }
  };

  const waiverFor = (c) => waivers.find((w) => w.control === c.id && w.active);
  const controls = run ? sortControls(run.controls) : (def?.controls || []).map((c) => ({ ...c, status: 'manual', automated: c.automated, checks: [], guidance: c.guidance, notRun: true }));

  return (
    <div className="chapter-page mt-page">
      <PageHero kicker="Security" title="Compliance frameworks" lede={FW_NOTE} onRefresh={() => load(fw)} busy={busy !== ''} />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <div className="snap-banner-acts" role="tablist" aria-label="Framework">
          {FRAMEWORKS.map(([id, label]) => (
            <button key={id} type="button" role="tab" aria-selected={fw === id} className={`btn sm ${fw === id ? '' : 'secondary'}`} onClick={() => setFw(id)}>{label}</button>
          ))}
        </div>
        <section className="mt-card">
          <h3><ClipboardCheck size={16} /> {def?.title || '…'} <span className="mt-hint">{def?.version}</span></h3>
          {run ? (
            <>
              <p>
                Score <b>{scoreText(run.summary)}</b>. Run {run.startedAt} by {run.runBy}.
              </p>
              {summaryLines(run.summary).map((l) => <p key={l} className="mt-hint">{l}</p>)}
              {run.readErrors?.length > 0 && <p className="mt-hint" role="alert">Could not read: {run.readErrors.join('; ')}.</p>}
            </>
          ) : (
            <p className="mt-hint">No run stored yet. The controls below are listed from the framework; none has a result. {def ? `${def.automatedControls} automated, ${def.manualControls} manual.` : ''}</p>
          )}
          <div className="snap-banner-acts">
            {canRun && <button type="button" className="btn sm secondary" disabled={busy === 'run'} onClick={runNow}>{busy === 'run' ? 'Running…' : 'Run check now'}</button>}
            {run && <button type="button" className="btn sm secondary" onClick={() => downloadText(runFileName(run, 'json'), `${JSON.stringify(run, null, 2)}\n`, 'application/json')}>Download JSON</button>}
            {run && <button type="button" className="btn sm secondary" onClick={exportCsv}>Download CSV</button>}
          </div>
          {!canRun && <p className="mt-hint">Only a user with write access can run a check; only an admin can record or revoke a waiver.</p>}
        </section>

        <section className="mt-card">
          <h3>Controls</h3>
          <table className="mt-table">
            <thead><tr><th>Result</th><th>Control</th><th>Kind</th><th>Detail</th></tr></thead>
            <tbody>
              {controls.map((c) => {
                const st = c.notRun ? { label: c.automated ? 'Not run' : 'Manual', tone: 'info' } : statusInfo(c);
                const w = waiverFor(c);
                return (
                  <tr key={c.id}>
                    <td><span className={`badge-pill ${st.tone}`}>{st.label}</span></td>
                    <td><span className="mono">{c.id}</span> {c.title}</td>
                    <td>{c.automated ? 'Automated' : 'Manual'}</td>
                    <td>
                      <details>
                        <summary>Evidence and guidance</summary>
                        {!c.notRun && evidenceLines(c).map((e) => <p key={e} className="mt-hint">{e}</p>)}
                        {c.remediation && <p><b>Fix:</b> {c.remediation}</p>}
                        {c.guidance && <p className="mt-hint">{c.automated ? 'Not covered by the checks: ' : 'To verify: '}{c.guidance}</p>}
                        {c.waiver && <p className="mt-hint">Waived by {c.waiver.approver} until {c.waiver.expiresAt}: {c.waiver.reason}</p>}
                        {c.expiredWaiver && <p className="mt-hint" role="alert">Waiver {c.expiredWaiver} has expired; the failure counts again.</p>}
                      </details>
                      {admin && !c.notRun && c.status === 'fail' && !c.waiver && !w && (
                        <button type="button" className="btn sm secondary" onClick={() => waive(c)}>Waive…</button>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </section>

        <section className="mt-card">
          <h3>Waivers</h3>
          {waivers.length === 0 && <p className="mt-hint">No waivers for this framework.</p>}
          {waivers.length > 0 && (
            <table className="mt-table">
              <thead><tr><th>Control</th><th>State</th><th>Approver</th><th>Ends</th><th>Reason</th><th /></tr></thead>
              <tbody>
                {waivers.map((w) => (
                  <tr key={w.id}>
                    <td className="mono">{w.control}</td>
                    <td>{w.active ? 'Active' : 'Expired'}</td>
                    <td>{w.approver}</td>
                    <td>{w.expiresAt}</td>
                    <td>{w.reason}</td>
                    <td>{admin && <button type="button" className="btn sm secondary" onClick={() => revoke(w)}>Revoke</button>}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </section>

        <section className="mt-card">
          <h3>History</h3>
          {history.length === 0 && <p className="mt-hint">No stored runs.</p>}
          {history.length > 0 && (
            <table className="mt-table">
              <thead><tr><th>Run</th><th>Score</th><th>Failed</th><th>Waived</th><th>Manual</th><th /></tr></thead>
              <tbody>
                {history.map((h) => (
                  <tr key={h.id}>
                    <td><span className="mono">{h.startedAt}</span> by {h.runBy}</td>
                    <td>{scoreText(h.summary)}</td>
                    <td>{h.summary.failed}</td>
                    <td>{h.summary.waived}</td>
                    <td>{h.summary.manual}</td>
                    <td><button type="button" className="btn sm secondary" onClick={() => open(h.id)}>Open</button></td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <p className="mt-hint">The newest 20 runs per framework are kept in the cluster; older ones are dropped.</p>
        </section>
        <p className="mt-hint">{VERIFY_NOTE}</p>
      </div>
    </div>
  );
}
