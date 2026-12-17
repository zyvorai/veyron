import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import {
  DISCOVERY_NOTE, canAbortJob, canMigrate, canResumeJob, confirmPhrase, jobActive, mapJob, isStale, issueText, mapSource, parseExports, planBody, planFields, planSummary,
  sourceBody, sourceFields,
} from './discovery.js';

/** VM discovery and migration, above the table on the VM discovery page. Admin only. */
export function Discovery({ role, onToast, onChanged }) {
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ rows: null, error: '' });
  const [plan, setPlan] = useState(null);
  const [body, setBody] = useState(null);
  const [exportsText, setExportsText] = useState('');
  const [scan, setScan] = useState(null);
  const [result, setResult] = useState(null);
  const [busy, setBusy] = useState(false);
  const [jobs, setJobs] = useState([]);

  const load = useCallback(async () => {
    try {
      setState({ rows: (await api.listDiscoverySources()).map(mapSource), error: '' });
    } catch (e) {
      setState({ rows: null, error: e.message || String(e) });
    }
  }, []);
  useEffect(() => {
    if (admin) load();
  }, [load, admin]);

  const loadJobs = useCallback(async () => {
    try {
      setJobs((await api.listDiscoveryJobs()).map(mapJob));
    } catch {
      /* the sources panel already reports connection problems */
    }
  }, []);
  const anyActive = jobs.some((j) => jobActive(j.raw));
  useEffect(() => {
    if (admin) loadJobs();
  }, [loadJobs, admin]);
  useEffect(() => {
    if (!admin || !anyActive) return undefined;
    const t = setInterval(loadJobs, 3000);
    return () => clearInterval(t);
  }, [admin, anyActive, loadJobs]);

  const abortJob = async (j) => {
    try {
      const done = await confirmDestroy(
        { title: `Abort job ${j.id}?`, message: 'The job stops before its next VM. Machines already created are kept; nothing is deleted. You can resume it later.', confirmLabel: 'Abort job' },
        (d) => d.abortDiscoveryJob(j.id),
      );
      if (done) await loadJobs();
    } catch (e) {
      fail(e);
    }
  };

  const resumeJob = async (j) => {
    try {
      const done = await confirmDestroy(
        { title: `Resume job ${j.id}?`, message: `Creates the ${j.progress.pending + j.progress.running} Machines still pending from ${j.source}, using the requests stored with the job (no new scan). Machines that already exist are left alone.`, confirmLabel: 'Resume job' },
        (d) => d.resumeDiscoveryJob(j.id),
      );
      if (done) await loadJobs();
    } catch (e) {
      fail(e);
    }
  };

  const refresh = async () => {
    await load();
    onChanged?.();
  };
  const fail = (e) => onToast?.(e.message || String(e), true);

  const add = async () => {
    const f = await askForm({
      title: 'Add a hypervisor source',
      message: 'Credentials are stored in a Secret and never shown again. Endpoints must be https.',
      confirmLabel: 'Add source',
      fields: sourceFields(),
    });
    if (!f) return;
    try {
      const v = await api.createDiscoverySource(sourceBody(f));
      onToast?.(v?.warnings?.length ? `Added. ${v.warnings.join(' ')}` : 'Source added. Run Test to check the connection.');
      await refresh();
    } catch (e) {
      fail(e);
    }
  };

  const test = async (s) => {
    setBusy(true);
    try {
      const t = await api.testDiscoverySource(s.name);
      onToast?.(`${s.name}: ${t.ok ? 'OK' : 'FAILED'}. ${t.message}`, !t.ok);
      await refresh();
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };

  const remove = async (s) => {
    try {
      const done = await confirmDestroy(
        { title: `Delete source ${s.name}?`, message: `Removes ${s.name} and its stored credentials. Machines already imported are not touched.`, confirmLabel: 'Delete source' },
        (d) => d.deleteDiscoverySource(s.name),
      );
      if (done) await refresh();
    } catch (e) {
      fail(e);
    }
  };

  const doScan = async (s) => {
    setBusy(true);
    try {
      setScan(await api.scanDiscovery(s.name));
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };

  const doPlan = async (b) => {
    setBusy(true);
    setResult(null);
    try {
      setPlan(await api.planDiscovery(b));
      setBody(b);
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };

  const ask = async () => {
    const f = await askForm({ title: 'Plan a migration', message: 'This only reads the source and shows what would be created.', confirmLabel: 'Plan', fields: planFields(state.rows || []) });
    if (f) await doPlan(planBody(f));
  };

  const dry = async () => {
    const ex = parseExports(exportsText);
    if (ex.error) return onToast?.(ex.error, true);
    setBusy(true);
    try {
      setResult(await api.dryRunDiscoveryMigration({ ...body, exports: ex.value }));
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };

  const start = async () => {
    const ex = parseExports(exportsText);
    if (ex.error) return onToast?.(ex.error, true);
    const n = plan.items.filter((i) => i.status === 'ready' && ex.value[i.vm]).length;
    if (!n) return onToast?.('No ready VM has an exported disk. Add exports first.', true);
    const phrase = confirmPhrase(plan.source, n);
    const typed = await askForm({
      title: `Create ${n} Machines from ${plan.source}?`,
      message: `${DISCOVERY_NOTE} Type exactly: ${phrase}`,
      confirmLabel: 'Review',
      fields: [{ name: 'confirm', label: 'Confirmation phrase', required: true, validate: (v) => (v === phrase ? null : `Type: ${phrase}`) }],
    });
    if (!typed) return;
    try {
      const done = await confirmDestroy(
        { title: `Create ${n} Machines?`, message: `${planSummary(plan)} Machines are created through the import path from the disks you exported. Nothing is changed on ${plan.source}. It runs as a background job: you can abort it between VMs and resume it if the API restarts. Abort never deletes Machines already created.`, confirmLabel: 'Create Machines' },
        async (d) => setResult(await d.startDiscoveryMigration({ ...body, exports: ex.value, plan_hash: plan.plan_hash, confirm: typed.confirm })),
      );
      if (done) {
        onChanged?.();
        await loadJobs();
      }
    } catch (e) {
      if (isStale(e)) {
        onToast?.('The inventory changed since the plan. Review the new plan before confirming.', true);
        await doPlan(body);
      } else fail(e);
    }
  };

  if (!admin) {
    return (
      <section className="page-snap-banner" aria-label="VM discovery">
        <div className="snap-banner warn"><b>VM discovery</b><p>Only an admin can manage hypervisor sources and migrations.</p></div>
      </section>
    );
  }
  const { rows, error } = state;
  return (
    <section className="page-snap-banner" aria-label="VM discovery">
      <div className="snap-banner warn">
        <b>VM discovery</b>
        <p>{DISCOVERY_NOTE}</p>
        {error && <p role="alert">Couldn’t load sources. {error}</p>}
        <div className="snap-banner-acts">
          <button type="button" className="btn sm secondary" onClick={add}>Add source</button>
          <button type="button" className="btn sm secondary" disabled={busy || !rows?.length} onClick={ask}>Plan a migration</button>
        </div>
        {rows?.map((s) => (
          <div key={s.name}>
            <p>
              <span className="mono">{s.name}</span> ({s.kind}) {s.url}. TLS: <b>{s.tls}</b>. Credentials: {s.creds}. Last test: {s.test}.
              {!s.implemented ? ' Scanning is not implemented for this kind.' : ''}
            </p>
            {s.warnings.map((w) => <p key={w} role="alert">Warning: {w}</p>)}
            <div className="snap-banner-acts">
              <button type="button" className="btn sm secondary" disabled={busy} onClick={() => test(s)}>Test</button>
              <button type="button" className="btn sm secondary" disabled={busy || !s.implemented} onClick={() => doScan(s)}>Scan</button>
              <button type="button" className="btn sm secondary" onClick={() => remove(s)}>Delete</button>
            </div>
          </div>
        ))}
        {scan && (
          <div>
            <p><b>Inventory of {scan.source.name}</b>: {scan.inventory.vms?.length || 0} VMs. {scan.note}</p>
            {scan.inventory.vms?.map((v) => (
              <p key={v.id || v.name}><span className="mono">{v.name}</span> {v.power_state} {v.cpus} vCPU</p>
            ))}
            <button type="button" className="btn sm secondary" onClick={() => setScan(null)}>Close</button>
          </div>
        )}
        {plan && (
          <div>
            <p><b>Plan.</b> {planSummary(plan)} Plan hash <span className="mono">{plan.plan_hash.slice(0, 12)}</span>.</p>
            {plan.items.map((i) => (
              <p key={i.vm_id || i.vm}>
                <span className="mono">{i.vm}</span> to <span className="mono">{i.namespace}/{i.machine}</span>, {i.cpus} vCPU, {i.memory}:{' '}
                {i.status === 'ready' ? 'ready' : `blocked. ${issueText(i.blockers)}`}
                {i.warnings?.length ? ` Warnings: ${issueText(i.warnings)}` : ''}
              </p>
            ))}
            <label>
              Exported disks (JSON, by VM name: image_url, sha256, format)
              <textarea value={exportsText} onChange={(e) => setExportsText(e.target.value)} rows={4} />
            </label>
            <div className="snap-banner-acts">
              <button type="button" className="btn sm secondary" disabled={busy} onClick={dry}>Dry run</button>
              <button type="button" className="btn sm" disabled={busy || !canMigrate(plan)} onClick={start}>Create Machines</button>
              <button type="button" className="btn sm secondary" onClick={() => { setPlan(null); setResult(null); }}>Discard plan</button>
            </div>
          </div>
        )}
        {jobs.length > 0 && (
          <div aria-label="Migrate jobs">
            <p><b>Migrate jobs</b> (last {jobs.length}, newest first)</p>
            {jobs.map((j) => (
              <div key={j.id}>
                <p>
                  <span className="mono">{j.id}</span> from {j.source}: <b>{j.state}</b>. {j.progress.text}
                  <progress value={j.progress.percent} max={100} aria-label={`${j.id} progress`} /> {j.progress.percent}%
                </p>
                {j.raw.vms.filter((v) => v.state === 'failed').map((v) => (
                  <p key={v.name} role="alert">{v.name}: {v.error}</p>
                ))}
                <div className="snap-banner-acts">
                  {canAbortJob(j.raw) && <button type="button" className="btn sm secondary" onClick={() => abortJob(j)}>Abort</button>}
                  {canResumeJob(j.raw) && <button type="button" className="btn sm" onClick={() => resumeJob(j)}>Resume</button>}
                </div>
              </div>
            ))}
          </div>
        )}
        {result && !result.job && (
          <p>
            {result.dry_run ? 'Dry run' : 'Run'}: {result.importable?.length || 0} importable, {result.awaiting_export?.length || 0} awaiting an exported disk,{' '}
            {result.blocked?.length || 0} blocked. {result.note}
          </p>
        )}
        {rows?.length === 0 && <p>No sources yet.</p>}
      </div>
    </section>
  );
}
