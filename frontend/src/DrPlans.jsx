import { useCallback, useEffect, useState } from 'react';
import { ShieldCheck } from 'lucide-react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { askForm, askText, askConfirm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import {
  DR_NOTE, MEASURED_NOTE, RUNBOOK_NOTE, checkLabel, humanMinutes, planBody, planDefaults, planFields, readinessHeadline,
  runRows, selectorText, statusInfo, testLines, testableCount,
} from './drPlans.js';
import './maintenance.css';

/** Disaster recovery plans: targets, readiness, restore tests and the generated runbook. Failover is never run from here. */
export function DrPlansPage({ role, onToast }) {
  const canEdit = ['admin', 'write'].includes(normRole(role));
  const admin = normRole(role) === 'admin';
  const [plans, setPlans] = useState(null);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState('');
  const [detail, setDetail] = useState(null);

  const load = useCallback(async () => {
    try {
      const r = await api.listDrPlans();
      setPlans(r.plans || []);
      setErr('');
    } catch (e) {
      setPlans(null);
      setErr(e.message || String(e));
    }
  }, []);
  useEffect(() => {
    load();
  }, [load]);

  const fail = (e) => onToast?.(e.message || String(e), true);
  const show = async (plan, kind, fn) => {
    setBusy(`${plan}/${kind}`);
    try {
      setDetail({ plan, kind, data: await fn() });
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const create = async () => {
    const form = await askForm({ title: 'New DR plan', message: DR_NOTE, confirmLabel: 'Create plan', fields: planFields() });
    if (!form) return;
    try {
      await api.createDrPlan(planBody(form));
      await load();
      onToast?.(`DR plan ${form.name} created`);
    } catch (e) {
      fail(e);
    }
  };

  const edit = async (p) => {
    const form = await askForm({ title: `Edit ${p.name}`, confirmLabel: 'Save', fields: planFields(planDefaults(p)) });
    if (!form) return;
    try {
      await api.updateDrPlan(p.name, planBody({ ...form, name: p.name }, p.tiers));
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const remove = async (p) => {
    try {
      const done = await confirmDestroy(
        { title: `Delete DR plan ${p.name}?`, message: 'The plan and its restore-test history are deleted. Machines and backups are left as they are.' },
        (d) => d.deleteDrPlan(p.name),
      );
      if (done) await load();
    } catch (e) {
      fail(e);
    }
  };

  const test = async (p) => {
    setBusy(`${p.name}/test`);
    try {
      const preview = await api.previewDrTest(p.name);
      const n = testableCount(preview);
      const body = [...testLines(preview), ...(preview.blockers || []).map((b) => `Blocked: ${b}`), '', preview.note].join('\n');
      if (n === 0 || (preview.blockers || []).length) {
        await askConfirm({ title: `Nothing to test in ${p.name}`, message: body, confirmLabel: 'Close' });
        return;
      }
      const title = `Restore-test ${n} machine${n === 1 ? '' : 's'} of ${p.name}?`;
      // The plan name must be typed; confirmDestroy is still the only door to the call that creates machines.
      const ask = async ({ message }) =>
        (await askText({
          title,
          message: `${message}\n\nType ${p.name} to confirm.`,
          placeholder: p.name,
          confirmLabel: 'Start test',
          validate: (v) => (v === p.name ? null : `Type ${p.name}`),
        })) === p.name;
      let started = null;
      const done = await confirmDestroy(
        { title, message: body, confirmLabel: 'Start test' },
        async (d) => {
          started = await d.runDrTest(p.name, p.name);
        },
        { ask },
      );
      if (!done) return;
      onToast?.(`Restore test ${started?.run?.id || ''} started. It runs one machine at a time; open Tests to follow it.`);
      await show(p.name, 'runs', () => api.drRuns(p.name));
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  return (
    <div className="chapter-page mt-page">
      <PageHero
        kicker="Storage and network"
        title="DR plans"
        lede={DR_NOTE}
        onRefresh={load}
        busy={busy !== ''}
      />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        {plans === null && !err && <p className="mt-hint">Loading…</p>}
        {plans?.length === 0 && <p className="mt-hint">No DR plans yet.</p>}
        {plans?.map((p) => (
          <section className="mt-card" key={p.name}>
            <h3><ShieldCheck size={16} /> <span className="mono">{p.name}</span></h3>
            <p>
              Machines in <span className="mono">{p.namespace}</span>
              {Object.keys(p.selector || {}).length > 0 && <>, labels <span className="mono">{selectorText(p.selector)}</span></>}
              {p.names?.length > 0 && <>, named <span className="mono">{p.names.join(', ')}</span></>}
              . RPO {humanMinutes(p.rpoMinutes)}, RTO {humanMinutes(p.rtoMinutes)}. Restore tests count for {p.restoreTestDays} days.
            </p>
            {p.tiers?.length > 0 && (
              <p className="mt-hint">
                Start order: {p.tiers.map((t, i) => `${i + 1}. ${t.name} (${t.machines.join(', ')})`).join(', then ')}.
              </p>
            )}
            {p.description && <p className="mt-hint">{p.description}</p>}
            <div className="snap-banner-acts">
              <button type="button" className="btn sm secondary" disabled={busy === `${p.name}/readiness`} onClick={() => show(p.name, 'readiness', () => api.drReadiness(p.name))}>Readiness</button>
              <button type="button" className="btn sm secondary" disabled={busy === `${p.name}/runbook`} onClick={() => show(p.name, 'runbook', () => api.drRunbook(p.name))}>Runbook</button>
              <button type="button" className="btn sm secondary" disabled={busy === `${p.name}/runs`} onClick={() => show(p.name, 'runs', () => api.drRuns(p.name))}>Tests</button>
              {admin && <button type="button" className="btn sm secondary" disabled={busy === `${p.name}/test`} onClick={() => test(p)}>{busy === `${p.name}/test` ? 'Working…' : 'Restore test'}</button>}
              {canEdit && <button type="button" className="btn sm secondary" onClick={() => edit(p)}>Edit</button>}
              {admin && <button type="button" className="btn sm secondary" onClick={() => remove(p)}>Delete plan</button>}
            </div>
            {detail?.plan === p.name && <Detail detail={detail} onClose={() => setDetail(null)} />}
          </section>
        ))}
        <div className="snap-banner-acts">
          {canEdit && <button type="button" className="btn sm secondary" onClick={create}>New DR plan</button>}
        </div>
        {!canEdit && <p className="mt-hint">Only a user with write access can change plans; only an admin can run a restore test or delete a plan.</p>}
        <p className="mt-hint">Verification: readiness, restore tests and runbooks are unit tested; see the DR plans page in the documentation for what has been run on a live cluster.</p>
      </div>
    </div>
  );
}

function Detail({ detail, onClose }) {
  const { kind, data } = detail;
  return (
    <div aria-label={`DR ${kind}`}>
      {kind === 'readiness' && <Readiness r={data} />}
      {kind === 'runbook' && <Runbook rb={data} />}
      {kind === 'runs' && <Runs data={data} />}
      <button type="button" className="btn sm secondary" onClick={onClose}>Close</button>
    </div>
  );
}

function Readiness({ r }) {
  const head = statusInfo(r.status);
  return (
    <>
      <p><span className={`badge-pill ${head.tone}`}>{head.label}</span> {readinessHeadline(r)}</p>
      {r.unreadable?.length > 0 && <p className="mt-hint" role="alert">Could not read: {r.unreadable.join(', ')}. Checks that need it are Unknown.</p>}
      <table className="mt-table">
        <thead><tr><th>Machine</th><th>Check</th><th>Result</th><th>Why</th></tr></thead>
        <tbody>
          {r.planChecks.map((c) => (
            <tr key={`plan/${c.id}`}><td>(plan)</td><td>{checkLabel(c.id)}</td><td><span className={`badge-pill ${statusInfo(c.status).tone}`}>{statusInfo(c.status).label}</span></td><td>{c.reason}</td></tr>
          ))}
          {r.machines.flatMap((m) => m.checks.map((c) => (
            <tr key={`${m.name}/${c.id}`}><td className="mono">{m.name}</td><td>{checkLabel(c.id)}</td><td><span className={`badge-pill ${statusInfo(c.status).tone}`}>{statusInfo(c.status).label}</span></td><td>{c.reason}</td></tr>
          )))}
        </tbody>
      </table>
      <p className="mt-hint">{r.basis}</p>
    </>
  );
}

function Runbook({ rb }) {
  return (
    <>
      <p className="mt-hint" role="note">{rb.notice || RUNBOOK_NOTE}</p>
      <h4>Failover</h4>
      <ol>{rb.failover.map((s) => <li key={s.n}><b>{s.title}.</b> {s.detail}</li>)}</ol>
      <h4>Failback</h4>
      <ol>{rb.failback.map((s) => <li key={s.n}><b>{s.title}.</b> {s.detail}</li>)}</ol>
    </>
  );
}

function Runs({ data }) {
  if (!data.runs?.length) return <p className="mt-hint">No restore tests recorded yet.</p>;
  return (
    <>
      {data.runs.map((run) => (
        <div key={run.id}>
          <p>Test <span className="mono">{run.id}</span>: {run.status}, started {run.startedAt} by {run.actor}{run.totalSeconds != null ? `, took ${run.totalSeconds} s` : ''}.</p>
          {run.leftovers?.length > 0 && <p className="ops-err" role="alert">Copies left behind, delete them: {run.leftovers.join(', ')}</p>}
          <table className="mt-table">
            <thead><tr><th>Machine</th><th>Result</th><th>Restore</th><th>Start</th><th>Measured to ready</th><th>Copy deleted</th><th>Detail</th></tr></thead>
            <tbody>
              {runRows(run).map((r) => (
                <tr key={r.key}><td className="mono">{r.machine}</td><td>{r.outcome}</td><td>{r.restore}</td><td>{r.start}</td><td>{r.measured}</td><td>{r.cleanup}</td><td>{r.reason}</td></tr>
              ))}
            </tbody>
          </table>
        </div>
      ))}
      <p className="mt-hint">{data.note || MEASURED_NOTE}</p>
    </>
  );
}
