import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { askConfirm, askForm, notice } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { APPS_NOTE, plainText, catalogBody, catalogFields, customBody, customFields, serviceText, openUrl, accessNote, updateBlock, clampTail, driftBadge } from './apps.js';
import { AppSecretsSheet } from './AppSecretsSheet.jsx';
import './maintenance.css';

/** Apps: popular containers and any image, deployed as Kubernetes Deployments. */
export function AppsPage({ role, onToast }) {
  const canWrite = ['admin', 'write'].includes(normRole(role));
  const [catalog, setCatalog] = useState([]);
  const [items, setItems] = useState([]);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState('');
  const [sheet, setSheet] = useState(null);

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
    setBusy('deploy');
    try {
      const r = await api.deployApp(body);
      const creds = r.credentials ? ` Its password is in Secret ${r.credentials.secret}.` : '';
      onToast?.(`Deployed ${r.namespace}/${r.name}.${creds}`);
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
    const f = await askForm({ title: `Deploy ${app.name}`, message: `${plainText(app.description)} Image ${app.image}.`, confirmLabel: 'Deploy', fields: catalogFields(app) });
    if (f) await send(catalogBody(app, f));
  };

  const sheetDeploy = async (app, f, secret_env) => {
    setSheet(null);
    const body = catalogBody(app, f);
    if (Object.keys(secret_env).length) body.secret_env = secret_env;
    await send(body);
  };

  const deployCustom = async () => {
    const f = await askForm({ title: 'Deploy any image', message: 'The image needs an explicit tag or digest. Pods get no host access and a few capabilities; set storage and a mount path for data that must survive a restart.', confirmLabel: 'Deploy', fields: customFields() });
    if (f) await send(customBody(f));
  };

  const update = async (a) => {
    if ((await askConfirm({ title: `Update ${a.namespace}/${a.name}?`, message: `Pulls ${a.image} again and restarts the pods. An app with storage is down for a moment.`, confirmLabel: 'Update' })) !== true) return;
    setBusy('update');
    try {
      const r = await api.updateApp(a.namespace, a.name);
      onToast?.(r.note || `Updating ${a.name}.`);
      await load();
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const showLogs = async (a) => {
    try {
      const r = await api.appLogs(a.namespace, a.name, clampTail(200));
      await notice({ title: `Logs: ${r.pod}`, message: (r.logs || '(no output)') + (r.truncated ? '\n[truncated]' : ''), confirmLabel: 'Close' });
    } catch (e) {
      fail(e);
    }
  };

  const remove = async (a) => {
    try {
      const done = await confirmDestroy(
        { title: `Remove ${a.namespace}/${a.name}?`, message: `The Deployment, Service and credentials Secret of ${a.name} are deleted. Its data volume is kept.`, confirmLabel: 'Remove' },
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
      {sheet && <AppSecretsSheet app={sheet} fields={catalogFields(sheet)} credentials={sheet.credentials} onClose={() => setSheet(null)} onDeploy={(f, se) => sheetDeploy(sheet, f, se)} />}
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <section className="mt-card">
          <h3>Deployed apps</h3>
          {items.length === 0 ? (
            <p className="mt-hint">Nothing deployed yet. Pick an app below.</p>
          ) : (
            <table className="mt-table">
              <thead><tr><th>Name</th><th>Namespace</th><th>App</th><th>Image</th><th>Ready</th><th>Config</th><th>Service</th><th>Open</th><th /></tr></thead>
              <tbody>
                {items.map((a) => (
                  <tr key={`${a.namespace}/${a.name}`}>
                    <td className="mono">{a.name}</td>
                    <td className="mono">{a.namespace}</td>
                    <td>{a.app}</td>
                    <td className="mono">{a.image}</td>
                    <td>{a.ready}/{a.replicas}</td>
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
