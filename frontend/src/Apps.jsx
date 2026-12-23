import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { APPS_NOTE, catalogBody, catalogFields, customBody, customFields, serviceText } from './apps.js';
import './maintenance.css';

/** Apps: popular containers and any image, deployed as Kubernetes Deployments. */
export function AppsPage({ role, onToast }) {
  const canWrite = ['admin', 'write'].includes(normRole(role));
  const [catalog, setCatalog] = useState([]);
  const [items, setItems] = useState([]);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState('');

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
    const f = await askForm({ title: `Deploy ${app.name}`, message: `${app.description} Image ${app.image}.`, confirmLabel: 'Deploy', fields: catalogFields(app) });
    if (f) await send(catalogBody(app, f));
  };

  const deployCustom = async () => {
    const f = await askForm({ title: 'Deploy any image', message: 'The image needs an explicit tag or digest. Pods get no host access and a few capabilities; set storage and a mount path for data that must survive a restart.', confirmLabel: 'Deploy', fields: customFields() });
    if (f) await send(customBody(f));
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
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <section className="mt-card">
          <h3>Deployed apps</h3>
          {items.length === 0 ? (
            <p className="mt-hint">Nothing deployed yet. Pick an app below.</p>
          ) : (
            <table className="mt-table">
              <thead><tr><th>Name</th><th>Namespace</th><th>App</th><th>Image</th><th>Ready</th><th>Service</th><th /></tr></thead>
              <tbody>
                {items.map((a) => (
                  <tr key={`${a.namespace}/${a.name}`}>
                    <td className="mono">{a.name}</td>
                    <td className="mono">{a.namespace}</td>
                    <td>{a.app}</td>
                    <td className="mono">{a.image}</td>
                    <td>{a.ready}/{a.replicas}</td>
                    <td className="mono">{serviceText(a.service)}</td>
                    <td>{canWrite && <button type="button" className="btn sm secondary" onClick={() => remove(a)}>Remove</button>}</td>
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
                  <td>{a.description}</td>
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
