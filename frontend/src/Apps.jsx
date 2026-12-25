import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { askConfirm, askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { APPS_NOTE, plainText, catalogBody, catalogFields, customBody, customFields, expiryText, KEEP_FOR_OPTIONS, serviceText, openUrl, accessNote, updateBlock, clampTail, driftBadge } from './apps.js';
import { stepQuestion, workloadStep, replicaField } from './workloadActions.js';
import { showCommand } from './commands.js';
import { affected, impactOf } from './blastRadius.js';
import { WhyStuck } from './WhyStuck.jsx';
import { AppSecretsSheet } from './AppSecretsSheet.jsx';
import './maintenance.css';

/** The newest lines of an app's log, refreshed every few seconds while it is open. Opened by itself after a deploy. */
function AppLogsPanel({ app, onClose }) {
  const [text, setText] = useState('');
  const [pod, setPod] = useState('');
  const [note, setNote] = useState('Waiting for the pod to start…');
  const [follow, setFollow] = useState(true);
  useEffect(() => {
    let alive = true;
    const pull = async () => {
      try {
        const r = await api.appLogs(app.namespace, app.name, clampTail(200));
        if (!alive) return;
        setPod(r.pod || '');
        setText(r.logs || '');
        setNote(r.logs ? '' : 'The pod is running but has printed nothing yet.');
      } catch (e) {
        if (alive) setNote(/no pod|not found|no running/i.test(e.message || '') ? 'Waiting for the pod to start…' : e.message || String(e));
      }
    };
    pull();
    if (!follow) return () => { alive = false; };
    const t = setInterval(pull, 3000);
    return () => { alive = false; clearInterval(t); };
  }, [app.namespace, app.name, follow]);
  return (
    <section className="mt-card" aria-label={`Logs for ${app.name}`}>
      <h3>Logs: {app.namespace}/{app.name}{pod ? ` (${pod})` : ''}</h3>
      <div className="mt-actions">
        <label><input type="checkbox" checked={follow} onChange={(e) => setFollow(e.target.checked)} /> Follow (every 3 s)</label>
        <button type="button" className="btn sm secondary" onClick={onClose}>Close</button>
      </div>
      {note && <p className="mt-hint">{note}</p>}
      {text && <pre className="mono" style={{ maxHeight: 320, overflow: 'auto', whiteSpace: 'pre-wrap' }}>{text}</pre>}
    </section>
  );
}

/** Apps: popular containers and any image, deployed as Kubernetes Deployments. */
export function AppsPage({ role, onToast }) {
  const canWrite = ['admin', 'write'].includes(normRole(role));
  const canExpire = normRole(role) === 'admin';
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(t);
  }, []);
  const [catalog, setCatalog] = useState([]);
  const [items, setItems] = useState([]);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState('');
  const [sheet, setSheet] = useState(null);
  const [logApp, setLogApp] = useState(null);

  const load = useCallback(async () => {
    setBusy('load');
    try {
      const [c, a] = await Promise.all([api.appCatalog(), api.apps()]);
      setCatalog(c.apps || []);
      setItems(a.items || []);
      setErr('');
    } catch (e) {
      setErr(e.message || String(e));
    } finally {
      setBusy('');
    }
  }, []);
  useEffect(() => {
    load();
  }, [load]);

  const fail = (e) => onToast?.(e.message || String(e), true);

  const send = async (body) => {
    if (body.keep_for_hours) {
      const ok = await askConfirm({ title: `Remove ${body.namespace}/${body.name} after ${body.keep_for_hours} hours?`, message: 'When the time is up its Deployment, Service and credentials Secret are deleted and any data volume is kept. If removing is not enabled on this server, it is stopped instead. You can extend it or keep it forever before then.', confirmLabel: 'Deploy' });
      if (ok !== true) return;
      body = { ...body, confirm_expiry: true };
    }
    setBusy('deploy');
    try {
      const r = await api.deployApp(body);
      showCommand(`Deploy ${r.namespace}/${r.name}`, r.command);
      const creds = r.credentials ? ` Its password is in Secret ${r.credentials.secret}.` : '';
      onToast?.(`Deployed ${r.namespace}/${r.name}.${creds}`);
      setLogApp({ namespace: r.namespace, name: r.name });
      await load();
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const deployCatalog = async (app) => {
    if (app.credentials?.length) {
      setSheet(app);
      return;
    }
    const f = await askForm({ title: `Deploy ${app.name}`, message: `${plainText(app.description)} Image ${app.image}.`, confirmLabel: 'Deploy', fields: catalogFields(app, { canExpire }) });
    if (f) await send(catalogBody(app, f));
  };

  const sheetDeploy = async (app, f, secret_env) => {
    setSheet(null);
    const body = catalogBody(app, f);
    if (Object.keys(secret_env).length) body.secret_env = secret_env;
    await send(body);
  };

  const deployCustom = async () => {
    const f = await askForm({ title: 'Deploy any image', message: 'The image needs an explicit tag or digest. Pods get no host access and a few capabilities; set storage and a mount path for data that must survive a restart.', confirmLabel: 'Deploy', fields: customFields({ canExpire }) });
    if (f) await send(customBody(f));
  };

  const update = async (a) => {
    if ((await askConfirm({ title: `Update ${a.namespace}/${a.name}?`, message: `Pulls ${a.image} again and restarts the pods. An app with storage is down for a moment.`, confirmLabel: 'Update', command: () => api.appCommand(a.namespace, a.name, 'update') })) !== true) return;
    setBusy('update');
    try {
      const r = await api.updateApp(a.namespace, a.name);
      showCommand(`Update ${a.namespace}/${a.name}`, r.command);
      onToast?.(r.note || `Updating ${a.name}.`);
      await load();
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const showLogs = (a) => setLogApp({ namespace: a.namespace, name: a.name });

  // Restart, Stop, Start and Scale go through the workload routes; the app is a Deployment.
  const lifecycle = async (a, act) => {
    const row = { ns: a.namespace, name: a.name, type: 'Deployment', replicas: a.replicas, undo: a.undo };
    let step = workloadStep(act, row);
    if (act === 'scale') {
      const f = await askForm({ title: `Scale ${a.namespace}/${a.name}`, message: `Now ${a.replicas} replica${a.replicas === 1 ? '' : 's'}. An app with storage keeps one.`, confirmLabel: 'Scale', fields: [replicaField(a.replicas)] });
      if (!f) return;
      const n = Number(f.replicas);
      step = { run: (x) => x.workloadAction(a.namespace, 'Deployment', a.name, 'scale', { replicas: n }), done: () => `${a.name}: ${n} replica${n === 1 ? '' : 's'} requested` };
      // Scaling to 0 stops the app, so it is asked about like Stop.
      if (n === 0 && a.replicas > 0) {
        step.confirm = { title: `Scale ${a.namespace}/${a.name} to 0?`, message: 'It stops serving until you scale it up or Start it.', confirmLabel: 'Scale down', danger: true };
        step.affects = affected('Deployment', 'scale', row, { replicas: 0 });
      }
    }
    if (!step || step.error) return fail(new Error(step?.error || 'Not available'));
    if (step.confirm && (await askConfirm(stepQuestion(step, api))) !== true) return;
    setBusy('act');
    try {
      const r = await step.run(api);
      showCommand(`${act} ${a.namespace}/${a.name}`, r?.command);
      onToast?.(step.done(r));
      await load();
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const run = async (call, done, title) => {
    setBusy('act');
    try {
      const r = await call();
      if (title) showCommand(title, r?.command);
      onToast?.(done);
      await load();
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const extend = async (a) => {
    const f = await askForm({ title: `Extend ${a.namespace}/${a.name}`, confirmLabel: 'Extend', fields: [{ name: 'hours', label: 'Add', options: KEEP_FOR_OPTIONS.filter((o) => o.value), defaultValue: '2' }] });
    if (f) await run(() => api.extendApp(a.namespace, a.name, Number(f.hours)), `${a.name}: expiry moved ${f.hours} hours later`, `Extend ${a.namespace}/${a.name}`);
  };

  // Keeping removes the expiry, a DELETE, so it goes through the same door as deletes.
  const keep = async (a) => {
    try {
      const done = await confirmDestroy(
        { title: `Keep ${a.namespace}/${a.name} forever?`, message: `Removes the expiry of ${a.name}, so it stays until you remove it.`, confirmLabel: 'Keep forever', command: () => api.appCommand(a.namespace, a.name, 'keep') },
        (x) => x.keepApp(a.namespace, a.name),
      );
      if (done) {
        onToast?.(`${a.name} is kept until you remove it`);
        await load();
      }
    } catch (e) {
      fail(e);
    }
  };

  const remove = async (a) => {
    try {
      const done = await confirmDestroy(
        { title: `Remove ${a.namespace}/${a.name}?`, message: `The Deployment, Service and credentials Secret of ${a.name} are deleted. Its data volume is kept.`, confirmLabel: 'Remove', command: () => api.appCommand(a.namespace, a.name, 'remove'), impact: impactOf([affected('app', 'delete', { ns: a.namespace, name: a.name })]) },
        (x) => x.deleteApp(a.namespace, a.name, false),
      );
      if (done) await load();
    } catch (e) {
      fail(e);
    }
  };

  return (
    <div className="chapter-page mt-page">
      <PageHero kicker="Compute" title="Apps" lede={APPS_NOTE} onRefresh={load} busy={busy !== ''} />
      {sheet && <AppSecretsSheet app={sheet} fields={catalogFields(sheet, { canExpire })} credentials={sheet.credentials} onClose={() => setSheet(null)} onDeploy={(f, se) => sheetDeploy(sheet, f, se)} />}
      {err && <div className="ops-err page-err">{err}</div>}
      {logApp && <AppLogsPanel app={logApp} onClose={() => setLogApp(null)} />}
      <div className="mt-inner">
        <section className="mt-card">
          <h3>Deployed apps</h3>
          {items.length === 0 ? (
            <p className="mt-hint">Nothing deployed yet. Pick an app below.</p>
          ) : (
            <table className="mt-table">
              <thead><tr><th>Name</th><th>Namespace</th><th>App</th><th>Image</th><th>Ready</th><th>Expires</th><th>Config</th><th>Service</th><th>Open</th><th /></tr></thead>
              <tbody>
                {items.map((a) => (
                  <tr key={`${a.namespace}/${a.name}`}>
                    <td className="mono">{a.name}</td>
                    <td className="mono">{a.namespace}</td>
                    <td>{a.app}</td>
                    <td className="mono">{a.image}</td>
                    <td>
                      {a.ready}/{a.replicas}
                      {a.ready < a.replicas && <WhyStuck ns={a.namespace} kind="Deployment" name={a.name} label="Why?" />}
                    </td>
                    <td>
                      {a.expiry ? (
                        <>
                          <span title={a.expiry.expires_at}>{expiryText(a, now)}</span>
                          {a.expiry.note && <div className="mt-hint">{a.expiry.note}</div>}
                          {canWrite && (
                            <div>
                              <button type="button" className="btn sm secondary" onClick={() => extend(a)}>Extend</button>
                              <button type="button" className="btn sm secondary" onClick={() => keep(a)}>Keep forever</button>
                            </div>
                          )}
                        </>
                      ) : <span className="mt-hint">Never</span>}
                    </td>
                    <td>{(() => { const b = driftBadge(a); return <span className={`badge-pill ${b.tone}`} title={b.title}>{b.label}</span>; })()}</td>
                    <td className="mono">{serviceText(a.service)}</td>
                    <td>
                      {openUrl(a) ? <a className="btn sm" href={openUrl(a)} target="_blank" rel="noopener noreferrer">Open</a> : null}
                      {accessNote(a) && <div className="mt-hint">{accessNote(a)}</div>}
                    </td>
                    <td>
                      {canWrite && (
                        <>
                          <button type="button" className="btn sm secondary" disabled={!!updateBlock(a)} title={updateBlock(a) || 'Pull the image tag again and restart'} onClick={() => update(a)}>Update</button>
                          <button type="button" className="btn sm secondary" onClick={() => showLogs(a)}>Logs</button>
                          <button type="button" className="btn sm secondary" title="Rolling restart" onClick={() => lifecycle(a, 'restart')}>Restart</button>
                          {a.replicas > 0 ? (
                            <button type="button" className="btn sm secondary" title="Scale to 0; Start brings the pods back" onClick={() => lifecycle(a, 'stop')}>Stop</button>
                          ) : (
                            <button type="button" className="btn sm secondary" onClick={() => lifecycle(a, 'start')}>Start</button>
                          )}
                          <button type="button" className="btn sm secondary" onClick={() => lifecycle(a, 'scale')}>Scale</button>
                          {a.undo && <button type="button" className="btn sm secondary" title={`Reverses: ${a.undo}`} onClick={() => lifecycle(a, 'undo')}>Undo</button>}
                          <button type="button" className="btn sm secondary" onClick={() => remove(a)}>Remove</button>
                        </>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </section>

        <section className="mt-card">
          <h3>Catalog</h3>
          <table className="mt-table">
            <thead><tr><th>App</th><th>What it is</th><th>Image</th><th>Port</th><th /></tr></thead>
            <tbody>
              {catalog.map((a) => (
                <tr key={a.id}>
                  <td>{a.name}</td>
                  <td>{plainText(a.description)}</td>
                  <td className="mono">{a.image}</td>
                  <td>{a.port}</td>
                  <td>{canWrite && <button type="button" className="btn sm" onClick={() => deployCatalog(a)}>Deploy…</button>}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {canWrite ? <div className="snap-banner-acts"><button type="button" className="btn sm secondary" onClick={deployCustom}>Deploy any image…</button></div> : <p className="mt-hint">A write or admin role is needed to deploy.</p>}
        </section>
      </div>
    </div>
  );
}
