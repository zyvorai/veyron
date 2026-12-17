import { useCallback, useEffect, useState } from 'react';
import { Globe } from 'lucide-react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { askForm, askText, askConfirm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import {
  OFF_NOTE, PUBLIC_NOTE, componentFields, componentFromForm, draftBody, draftFromPage, draftProblem, incidentFields, incidentFromForm,
  overrideBody, overrideFields, overrideText, previewHeadline, publishPrompt, sameDraft, sourceText, statusInfo,
} from './statusPage.js';
import './maintenance.css';

/** Build the public status page: components, incidents, manual overrides, a preview and the publish step. Admin only. */
export function StatusPageEditor({ role, onToast }) {
  const admin = normRole(role) === 'admin';
  const [saved, setSaved] = useState(null);
  const [draft, setDraft] = useState(null);
  const [preview, setPreview] = useState(null);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState('');

  const load = useCallback(async () => {
    if (!admin) return;
    try {
      const r = await api.statusPage();
      setSaved(r);
      setDraft(draftFromPage(r.page));
      setErr('');
    } catch (e) {
      setErr(e.message || String(e));
    }
  }, [admin]);
  useEffect(() => {
    load();
  }, [load]);

  const fail = (e) => onToast?.(e.message || String(e), true);
  const dirty = saved && draft && !sameDraft(draft, draftFromPage(saved.page));
  const page = saved?.page;

  const run = async (what, fn) => {
    setBusy(what);
    try {
      await fn();
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const editPage = async () => {
    const form = await askForm({
      title: 'Page title and description',
      confirmLabel: 'Apply',
      fields: [
        { name: 'title', label: 'Title (public)', defaultValue: draft.title },
        { name: 'description', label: 'Description (public)', defaultValue: draft.description, required: false },
      ],
    });
    if (form) setDraft((d) => ({ ...d, title: form.title, description: form.description }));
  };
  const addComponent = async () => {
    const form = await askForm({ title: 'New component', confirmLabel: 'Add', fields: componentFields() });
    if (!form) return;
    try {
      setDraft((d) => ({ ...d, components: [...d.components, componentFromForm(form)] }));
    } catch (e) {
      fail(e);
    }
  };
  const editComponent = async (c) => {
    const form = await askForm({ title: `Edit ${c.name}`, confirmLabel: 'Apply', fields: componentFields(c) });
    if (!form) return;
    try {
      const next = componentFromForm(form, c);
      setDraft((d) => ({ ...d, components: d.components.map((x) => (x.id === c.id ? next : x)) }));
    } catch (e) {
      fail(e);
    }
  };
  const removeComponent = (c) =>
    setDraft((d) => ({
      ...d,
      components: d.components.filter((x) => x.id !== c.id),
      incidents: d.incidents.map((i) => ({ ...i, componentIds: i.componentIds.filter((id) => id !== c.id) })),
    }));
  const editIncident = async (i) => {
    const form = await askForm({ title: i ? `Edit ${i.title}` : 'New incident', confirmLabel: 'Apply', fields: incidentFields(i, draft.components) });
    if (!form) return;
    try {
      const next = incidentFromForm(form, i, draft.components);
      setDraft((d) => ({ ...d, incidents: i ? d.incidents.map((x) => (x === i ? next : x)) : [...d.incidents, next] }));
    } catch (e) {
      fail(e);
    }
  };

  const save = () =>
    run('save', async () => {
      const r = await api.saveStatusPage(draftBody(draft));
      setSaved(r);
      setDraft(draftFromPage(r.page));
      setPreview(null);
      onToast?.('Status page saved');
    });

  const doPreview = () =>
    run('preview', async () => {
      setPreview(await api.previewStatusPage(draftBody(draft)));
    });

  const publish = () =>
    run('publish', async () => {
      if (dirty) throw new Error('Save the page first: only a saved page can be published');
      const p = await api.previewStatusPage(null);
      setPreview(p);
      const { title, message } = publishPrompt(p, page.title);
      const ask = async ({ message: m }) =>
        (await askText({
          title,
          message: m,
          placeholder: page.title,
          confirmLabel: 'Publish',
          validate: (v) => (v === page.title ? null : 'Type the page title exactly'),
        })) === page.title;
      const done = await confirmDestroy({ title, message, confirmLabel: 'Publish' }, (d) => d.publishStatusPage(p.planHash, page.title), { ask });
      if (done) {
        await load();
        onToast?.('Status page published');
      }
    });

  const unpublish = () =>
    run('unpublish', async () => {
      const ok = await askConfirm({ title: 'Take the status page off?', message: 'The public addresses answer 404 again (other replicas may serve it for up to 15 seconds).', confirmLabel: 'Take it off' });
      if (!ok) return;
      const r = await api.unpublishStatusPage();
      setSaved(r);
      onToast?.('Status page is off');
    });

  const setOverride = (c) =>
    run(`ov/${c.id}`, async () => {
      const form = await askForm({ title: `Set ${c.name} by hand`, message: 'Your name and the time are recorded. The public page shows only the status.', confirmLabel: 'Set status', fields: overrideFields() });
      if (!form) return;
      setSaved(await api.setStatusOverride(c.id, overrideBody(form)));
    });
  const clearOverride = (c) =>
    run(`ov/${c.id}`, async () => {
      const done = await confirmDestroy(
        { title: `Clear the manual status of ${c.name}?`, message: 'The component shows what the recording says again, publicly if the page is published.', confirmLabel: 'Clear' },
        (d) => d.clearStatusOverride(c.id),
      );
      if (done) await load();
    });

  if (!admin) {
    return (
      <div className="chapter-page mt-page">
        <PageHero kicker="Operations" title="Status page" lede={PUBLIC_NOTE} />
        <div className="mt-inner"><p className="mt-hint">Only an admin can build or publish the status page.</p></div>
      </div>
    );
  }

  const problem = draft ? draftProblem(draft) : null;
  const savedOv = (id) => page?.components?.find((c) => c.id === id)?.override;

  return (
    <div className="chapter-page mt-page">
      <PageHero kicker="Operations" title="Status page" lede={PUBLIC_NOTE} onRefresh={load} busy={busy !== ''} />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        {!draft && !err && <p className="mt-hint">Loading…</p>}
        {draft && (
          <>
            <section className="mt-card">
              <h3><Globe size={16} /> {draft.title || 'Untitled page'} <span className={`badge-pill ${page?.enabled ? 'ok' : 'info'}`}>{page?.enabled ? 'Published' : 'Off'}</span></h3>
              {page?.enabled
                ? <p>Public since {page.publishedAt} (published by {page.publishedBy}). Addresses: <span className="mono">{saved.urls.json}</span> and <span className="mono">{saved.urls.html}</span>. Changes you save and overrides go live at once (within 15 seconds).</p>
                : <p>{OFF_NOTE}</p>}
              {draft.description && <p className="mt-hint">{draft.description}</p>}
              <p className="mt-hint">Last edited by {page?.updatedBy || 'nobody yet'}{page?.updatedAt ? ` at ${page.updatedAt}` : ''}.</p>
              <div className="snap-banner-acts">
                <button type="button" className="btn sm secondary" onClick={editPage}>Edit title</button>
                <button type="button" className="btn sm secondary" disabled={busy !== '' || !!problem} onClick={save}>{dirty ? 'Save changes' : 'Save'}</button>
                <button type="button" className="btn sm secondary" disabled={busy !== '' || !!problem} onClick={doPreview}>Preview</button>
                {!page?.enabled && <button type="button" className="btn sm" disabled={busy !== '' || !!problem || dirty || !page?.revision} onClick={publish}>Publish…</button>}
                {page?.enabled && <button type="button" className="btn sm secondary" disabled={busy !== ''} onClick={unpublish}>Take off</button>}
              </div>
              {problem && <p className="mt-hint">{problem} before saving or previewing.</p>}
              {dirty && <p className="mt-hint" role="status">You have unsaved changes. Preview shows them; publishing uses the saved page.</p>}
            </section>

            <section className="mt-card" aria-label="Components">
              <h3>Components</h3>
              {draft.components.length === 0 && <p className="mt-hint">No components yet.</p>}
              {draft.components.length > 0 && (
                <table className="mt-table">
                  <thead><tr><th>Public name</th><th>Source (private)</th><th>Name shown</th><th>Manual status</th><th /></tr></thead>
                  <tbody>
                    {draft.components.map((c) => {
                      const ov = savedOv(c.id);
                      return (
                        <tr key={c.id}>
                          <td>{c.name}</td>
                          <td className="mono">{sourceText(c)}</td>
                          <td>{c.exposeSource ? 'yes' : 'no'}</td>
                          <td>{ov ? overrideText(ov) : <span className="mt-hint">Follows the recording</span>}</td>
                          <td>
                            <div className="snap-banner-acts">
                              <button type="button" className="btn sm secondary" onClick={() => editComponent(c)}>Edit</button>
                              <button type="button" className="btn sm secondary" onClick={() => removeComponent(c)}>Remove</button>
                              {page?.components?.some((x) => x.id === c.id) && !dirty && <button type="button" className="btn sm secondary" disabled={busy === `ov/${c.id}`} onClick={() => setOverride(c)}>Set status</button>}
                              {ov && <button type="button" className="btn sm secondary" disabled={busy === `ov/${c.id}`} onClick={() => clearOverride(c)}>Clear</button>}
                            </div>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
              <div className="snap-banner-acts">
                <button type="button" className="btn sm secondary" onClick={addComponent}>Add component</button>
              </div>
              <p className="mt-hint">Status comes from the latest recorded frame of the machines behind a component (operational, degraded when a fifth or fewer are down, partial or major outage), or from a manual status. With no fresh frame it shows "Status unavailable": the page never claims what Veyron has not seen. A manual status is saved on its own and records who set it and when.</p>
            </section>

            <section className="mt-card" aria-label="Incidents">
              <h3>Incident notes</h3>
              {draft.incidents.length === 0 && <p className="mt-hint">No incidents.</p>}
              {draft.incidents.map((i) => (
                <div key={i.id || i.title}>
                  <p><b>{i.title}</b> <span className={`badge-pill ${statusInfo(i.status).tone}`}>{statusInfo(i.status).label}</span></p>
                  {i.body && <p className="mt-hint">{i.body}</p>}
                  <p className="mt-hint">Affects: {i.componentIds.map((id) => draft.components.find((c) => c.id === id)?.name).filter(Boolean).join(', ') || 'no component'}</p>
                  <div className="snap-banner-acts">
                    <button type="button" className="btn sm secondary" onClick={() => editIncident(i)}>Edit</button>
                    <button type="button" className="btn sm secondary" onClick={() => setDraft((d) => ({ ...d, incidents: d.incidents.filter((x) => x !== i) }))}>Remove</button>
                  </div>
                </div>
              ))}
              <div className="snap-banner-acts">
                <button type="button" className="btn sm secondary" onClick={() => editIncident(null)}>Add incident</button>
              </div>
              <p className="mt-hint">The text is public. Do not put machine names, addresses or namespaces in it; the preview warns when it finds them. Resolved incidents leave the page after 7 days.</p>
            </section>

            {preview && (
              <section className="mt-card" aria-label="Preview">
                <h3>Preview</h3>
                <p>{previewHeadline(preview)}{preview.draft ? ' (unsaved draft)' : ''}</p>
                {preview.warnings.map((w, i) => <p key={i} role="alert" className="ops-err">{w}</p>)}
                <div className="mt-card" aria-label="What the public sees">
                  <b>{preview.public.title}</b>
                  {preview.public.description && <p className="mt-hint">{preview.public.description}</p>}
                  <p><span className={`badge-pill ${statusInfo(preview.public.overall).tone}`}>{statusInfo(preview.public.overall).label}</span></p>
                  <table className="mt-table">
                    <tbody>
                      {preview.public.components.map((c) => (
                        <tr key={c.name}>
                          <td>{c.name}{c.source ? <span className="mt-hint"> ({c.source})</span> : null}</td>
                          <td><span className={`badge-pill ${statusInfo(c.status).tone}`}>{statusInfo(c.status).label}</span></td>
                          <td className="mt-hint">{c.lastUpdate ? `Last update ${c.lastUpdate}` : 'No update time'}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                  {preview.public.incidents.map((i) => (
                    <p key={`${i.title}/${i.updatedAt}`}><b>{i.title}</b> <span className={`badge-pill ${statusInfo(i.status).tone}`}>{statusInfo(i.status).label}</span><br />{i.text}<br /><span className="mt-hint">Updated {i.updatedAt}{i.components.length ? ` · Affects ${i.components.join(', ')}` : ''}</span></p>
                  ))}
                </div>
                <p className="mt-hint">{preview.note} Plan hash <span className="mono">{preview.planHash.slice(0, 12)}</span>{preview.matchesSaved ? '' : ' (differs from the saved page)'}.</p>
              </section>
            )}
            <p className="mt-hint">Publishing needs an admin, the title typed in full and a saved page you have previewed. The two public addresses are the only routes reachable without signing in, GET only, rate limited. Verification: built and unit tested (including escaping and what leaves the page); not verified on a live public deployment.</p>
          </>
        )}
      </div>
    </div>
  );
}
