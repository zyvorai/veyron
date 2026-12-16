import { useCallback, useEffect, useState } from 'react';
import { ClipboardCheck } from 'lucide-react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { canMutate, normRole } from './roles.js';
import { PageHero } from './PageHero.jsx';
import {
  CHANGE_NOTE, actionLabel, approveFields, canCancel, canExecute, changeBody, changeFields, decideState, executeBody, executeFields,
  failedChecks, isRefused, rejectFields, statusInfo,
} from './changeApprovals.js';
import './maintenance.css';

/** Change approvals: file a disruptive change, a different admin approves, then an execute step re-checks and runs it. */
export function ChangeApprovalsPage({ role, me, onToast }) {
  const mutate = canMutate(role);
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ data: null, err: '', busy: true });
  const [actions, setActions] = useState(null);
  const [open, setOpen] = useState('');
  const [report, setReport] = useState({});
  const [filter, setFilter] = useState('');

  const load = useCallback(async () => {
    try {
      const data = await api.listChangeRequests();
      setState({ data, err: '', busy: false });
    } catch (e) {
      setState((s) => ({ ...s, err: e.message || String(e), busy: false }));
    }
  }, []);

  useEffect(() => {
    load();
    api.changeActions().then(setActions).catch(() => {});
    const t = setInterval(load, 15_000);
    return () => clearInterval(t);
  }, [load]);

  const fail = (e) => onToast?.(e.message || String(e), true);

  const file = async () => {
    const form = await askForm({
      title: 'File a change request',
      message: 'A different admin has to approve it before it can run. Nothing happens to the machine now.',
      confirmLabel: 'File request',
      fields: changeFields(),
    });
    if (!form) return;
    try {
      const r = await api.fileChangeRequest(changeBody(form));
      await load();
      onToast?.(`Change request ${r.request.id} filed`);
    } catch (e) {
      fail(e);
    }
  };

  const decide = async (req, yes) => {
    const form = await askForm({
      title: `${yes ? 'Approve' : 'Reject'} ${req.id}`,
      message: `${actionLabel(req.action)} ${req.namespace}/${req.name}. Filed by ${req.requestedBy}: ${req.reason}`,
      confirmLabel: yes ? 'Approve' : 'Reject',
      fields: yes ? approveFields() : rejectFields(),
    });
    if (!form) return;
    try {
      if (yes) await api.approveChange(req.id, form.comment || '');
      else await api.rejectChange(req.id, form.comment);
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const cancel = async (req) => {
    try {
      await api.cancelChange(req.id);
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const recheck = async (req) => {
    try {
      const r = await api.checkChange(req.id);
      setReport((x) => ({ ...x, [req.id]: r.report }));
    } catch (e) {
      fail(e);
    }
  };

  const run = async (req) => {
    const form = await askForm({
      title: `Run ${req.id}`,
      message: `${actionLabel(req.action)} ${req.namespace}/${req.name}. Veyron re-checks that the machine is unchanged, the planned window and the maintenance windows first.`,
      confirmLabel: 'Continue',
      fields: executeFields(req.id),
    });
    if (!form) return;
    try {
      const done = await confirmDestroy(
        {
          title: `${actionLabel(req.action)} ${req.namespace}/${req.name}?`,
          message: `This runs the approved change now. ${req.action === 'vm.delete' ? 'The machine is deleted and this cannot be undone.' : ''}`,
          confirmLabel: 'Run change',
        },
        (d) => d.executeChange(req.id, executeBody(form)),
      );
      if (done) {
        await load();
        onToast?.(`Change ${req.id} ran`);
      }
    } catch (e) {
      if (isRefused(e)) onToast?.(`Not run: ${e.message}`, true);
      else fail(e);
      await load();
    }
  };

  const { data, err, busy } = state;
  const rows = (data?.requests || []).filter((r) => !filter || r.status === filter);
  const counts = data?.counts || {};
  return (
    <div className="chapter-page mt-page">
      <PageHero
        kicker="Operations"
        title="Change approvals"
        lede="File a disruptive change, have a different admin approve it, then run it. Running re-checks the machine, the planned window and the maintenance windows."
        onRefresh={load}
        busy={busy}
      />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <section className="mt-card">
          <h3><ClipboardCheck size={16} /> How it works</h3>
          <p className="mt-hint">{CHANGE_NOTE}</p>
          {actions && (
            <p className="mt-hint">
              Supported: {actions.supported.map((a) => a.action).join(', ')}. Not implemented yet:{' '}
              {actions.notImplemented.map((a) => a.action).join(', ')}.
            </p>
          )}
          <div className="acts">
            <button type="button" className="btn sm" disabled={!mutate} onClick={file}>File a change request…</button>
            <select value={filter} onChange={(e) => setFilter(e.target.value)} aria-label="Filter by status">
              <option value="">All ({(data?.requests || []).length})</option>
              {Object.entries(counts).map(([s, n]) => <option key={s} value={s}>{statusInfo(s).label} ({n})</option>)}
            </select>
          </div>
          {!mutate && <p className="mt-hint">Filing needs the write role.</p>}
        </section>
        {rows.length === 0 && !busy && <section className="mt-card"><p className="mt-hint">No change requests.</p></section>}
        {rows.map((r) => {
          const st = statusInfo(r.status);
          const dec = decideState(r, me, admin);
          const rep = report[r.id];
          return (
            <section className="mt-card" key={r.id}>
              <h3>
                <span className="mono">{r.id}</span> {actionLabel(r.action)} <span className="mono">{r.namespace}/{r.name}</span>{' '}
                <span className={`badge-pill ${st.tone}`}>{st.label}</span>
              </h3>
              <p className="mt-hint">
                Filed by {r.requestedBy} at {r.requestedAt}: {r.reason}. Expires {r.expiresAt}.
                {r.plannedStart ? ` Planned ${r.plannedStart} to ${r.plannedEnd}.` : ''}
                {r.targetNode ? ` Target node ${r.targetNode}.` : ''}
                {r.decidedBy ? ` ${r.status === 'rejected' ? 'Rejected' : 'Approved'} by ${r.decidedBy}${r.decisionComment ? `: ${r.decisionComment}` : ''}.` : ''}
                {r.result ? ` Result: ${r.result}` : ''}
              </p>
              <div className="acts">
                {r.status === 'pending' && (
                  <>
                    <button type="button" className="btn sm" disabled={!dec.ok} title={dec.why} onClick={() => decide(r, true)}>Approve…</button>
                    <button type="button" className="btn sm secondary" disabled={!dec.ok} title={dec.why} onClick={() => decide(r, false)}>Reject…</button>
                  </>
                )}
                {r.status === 'approved' && (
                  <>
                    <button type="button" className="btn sm secondary" disabled={!mutate} onClick={() => recheck(r)}>Re-check (dry run)</button>
                    <button type="button" className="btn sm" disabled={!canExecute(r, admin)} onClick={() => run(r)}>Run…</button>
                  </>
                )}
                {canCancel(r, me, admin) && <button type="button" className="btn sm secondary" onClick={() => cancel(r)}>Cancel request</button>}
                <button type="button" className="btn sm secondary" onClick={() => setOpen(open === r.id ? '' : r.id)}>{open === r.id ? 'Hide history' : 'History'}</button>
              </div>
              {r.status === 'pending' && !dec.ok && dec.why && <p className="mt-hint">{dec.why}</p>}
              {rep && (
                <div>
                  <p><b>Dry run.</b> {rep.wouldRun ? 'It would run now.' : `It would not run: ${failedChecks(rep).join(' ')}`}</p>
                  <table className="mt-table">
                    <thead><tr><th>Check</th><th>Result</th><th>Detail</th></tr></thead>
                    <tbody>
                      {rep.checks.map((c) => (
                        <tr key={c.name}><td>{c.name}</td><td><span className={`badge-pill ${c.ok ? 'ok' : 'err'}`}>{c.ok ? 'Pass' : 'Fail'}</span></td><td>{c.detail}</td></tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
              {open === r.id && (
                <table className="mt-table">
                  <thead><tr><th>When</th><th>Step</th><th>By</th><th>Note</th></tr></thead>
                  <tbody>
                    {r.history.map((h, i) => <tr key={`${h.at}-${i}`}><td>{h.at}</td><td>{h.step}</td><td>{h.by}</td><td>{h.note}</td></tr>)}
                  </tbody>
                </table>
              )}
            </section>
          );
        })}
      </div>
    </div>
  );
}
