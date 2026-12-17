import { useCallback, useEffect, useState } from 'react';
import { Library } from 'lucide-react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { downloadText } from './fleetReports.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { CL_NOTE, EXPORT_NOTE, GIT_NOTE, TEMPLATE_NOTE, applyBody, rollbackBody, rollbackOffer, templateBody, templateFields, blueprintText, exportBody, exportFields, parseBlueprintText, profileBody, profileFields, importBody, parseBundleText, sourceBody, sourceFields, trustInfo } from './contentLibrary.js';
import './maintenance.css';

/** Content library: signed bundles imported as drafts, cluster blueprints, and git template sources. */
export function ContentLibraryPage({ role, onToast }) {
  const admin = normRole(role) === 'admin';
  const canWrite = ['admin', 'write'].includes(normRole(role));
  const [tab, setTab] = useState('drafts');
  const [drafts, setDrafts] = useState([]);
  const [keys, setKeys] = useState([]);
  const [blueprints, setBlueprints] = useState([]);
  const [sources, setSources] = useState([]);
  const [profiles, setProfiles] = useState([]);
  const [templates, setTemplates] = useState([]);
  const [applyResult, setApplyResult] = useState(null);
  const [rbPlan, setRbPlan] = useState(null);
  const [applies, setApplies] = useState(null);
  const [editor, setEditor] = useState(null);
  const [report, setReport] = useState(null);
  const [text, setText] = useState('');
  const [checked, setChecked] = useState(null);
  const [allowUnsigned, setAllowUnsigned] = useState(false);
  const [confirmName, setConfirmName] = useState('');
  const [plan, setPlan] = useState(null);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState('');

  const load = useCallback(async () => {
    setBusy('load');
    try {
      const [d, k, b, s, p, t] = await Promise.all([api.contentDrafts(), api.contentKeys(), api.clusterBlueprints(), api.gitSources(), api.clusterProfiles(), api.customTemplates()]);
      setDrafts(d.drafts || []);
      setKeys(k.keys || []);
      setBlueprints(b.blueprints || []);
      setSources(s.sources || []);
      setProfiles(p.profiles || []);
      setTemplates(t.templates || []);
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
  const parsed = parseBundleText(text);

  const verify = async () => {
    if (!parsed.ok) return setChecked({ error: parsed.error });
    try {
      setChecked(await api.verifyBundle(parsed.bundle));
    } catch (e) {
      setChecked({ error: e.message || String(e), problems: e.body?.problems });
    }
  };

  const doImport = async () => {
    try {
      await api.importBundle(importBody(parsed.bundle, allowUnsigned, confirmName));
      onToast?.('Stored as drafts. Nothing was applied.');
      setText('');
      setChecked(null);
      await load();
      setTab('drafts');
    } catch (e) {
      fail(e);
    }
  };

  const addKey = async () => {
    const f = await askForm({
      title: 'Trust a signing key',
      message: 'Bundles signed by this ed25519 key can be imported without the unsigned override. The change is written to the audit log.',
      confirmLabel: 'Trust key',
      fields: [
        { name: 'public_key', label: 'Public key (base64, 32 bytes)', validate: (v) => (String(v).trim() ? null : 'Required') },
        { name: 'label', label: 'Label', validate: (v) => (String(v).trim() ? null : 'Required') },
      ],
    });
    if (!f) return;
    try {
      await api.addContentKey({ public_key: String(f.public_key).trim(), label: String(f.label).trim() });
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const destroy = async (title, message, call) => {
    try {
      if (await confirmDestroy({ title, message }, call)) await load();
    } catch (e) {
      fail(e);
    }
  };

  const showPlan = async (name) => {
    const ns = await askForm({ title: `Plan ${name}`, message: 'This only builds a plan. Nothing is created.', confirmLabel: 'Show plan', fields: [{ name: 'namespace', label: 'Create the machines in namespace', validate: (v) => (String(v).trim() ? null : 'Required') }] });
    if (!ns) return;
    try {
      const r = await api.blueprintApply(name, applyBody(String(ns.namespace).trim(), null, name, false));
      setPlan({ ...r.plan, name });
    } catch (e) {
      fail(e);
    }
  };

  const applyPlan = async () => {
    try {
      let result = null;
      const done = await confirmDestroy(
        {
          title: `Create ${plan.steps.length} machine(s) from ${plan.name}?`,
          message: `Plan ${plan.hash.slice(0, 12)} in namespace ${plan.namespace}. Nothing is rolled back automatically: machines created before a failure stay, and an admin can then ask for a rollback.`,
        },
        async (d) => {
          result = await d.applyBlueprint(plan.name, applyBody(plan.namespace, plan, plan.name, true));
        },
      );
      if (done) {
        setApplyResult({ ...result, name: plan.name });
        setRbPlan(null);
        await load();
      }
    } catch (e) {
      fail(e);
    }
  };

  const showApplies = async (name) => {
    try {
      const r = await api.blueprintApplies(name);
      setApplies({ name, rows: r.applies || [] });
    } catch (e) {
      fail(e);
    }
  };

  const planRollback = async (name, id) => {
    try {
      const r = await api.blueprintRollbackPlan(name, id);
      setRbPlan({ ...r.plan, name });
    } catch (e) {
      fail(e);
    }
  };

  const runRollback = async () => {
    const f = await askForm({
      title: `Roll back apply ${rbPlan.apply_id}`,
      message: `This deletes ${rbPlan.will_delete.length} machine(s) listed in the plan. Type the phrase to confirm.`,
      confirmLabel: 'Delete machines',
      fields: [{ name: 'phrase', label: `Type: ${rbPlan.confirm_phrase}`, validate: (v) => (String(v).trim() === rbPlan.confirm_phrase ? null : 'Type the phrase exactly') }],
    });
    if (!f) return;
    try {
      let result = null;
      const done = await confirmDestroy(
        { title: `Delete ${rbPlan.will_delete.length} machine(s)?`, message: `Only machines apply ${rbPlan.apply_id} created, with the recorded UID, are deleted. Plan ${rbPlan.hash.slice(0, 12)}.`, confirmLabel: 'Delete machines' },
        async (d) => {
          result = await d.rollbackBlueprintApply(rbPlan.name, rbPlan.apply_id, rollbackBody(rbPlan, f.phrase));
        },
      );
      if (done) {
        onToast?.(`Rolled back: ${(result.outcome.deleted || []).length} deleted, ${(result.outcome.skipped || []).length} left alone.`);
        setRbPlan(null);
        setApplyResult(null);
        setApplies(null);
        await load();
      }
    } catch (e) {
      fail(e);
    }
  };

  const addTemplate = async () => {
    const f = await askForm({ title: 'New custom template', message: TEMPLATE_NOTE, confirmLabel: 'Create', fields: templateFields() });
    if (!f) return;
    try {
      await api.createCustomTemplate(templateBody(f));
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const addSource = async () => {
    const f = await askForm({ title: 'Add a git template source', message: GIT_NOTE, confirmLabel: 'Add source', fields: sourceFields() });
    if (!f) return;
    try {
      await api.addGitSource(sourceBody(f));
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const sync = async (name, dry) => {
    setBusy('sync');
    try {
      const r = await api.syncGitSource(name, { dry_run: dry });
      onToast?.(`${dry ? 'Checked' : 'Stored'} ${r.sync.drafts.length} file(s) at ${r.sync.sha.slice(0, 12)}.`);
      await load();
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const openEditor = async (name) => {
    try {
      const r = await api.clusterBlueprint(name);
      setReport(null);
      setEditor({ name, text: blueprintText(r.blueprint) });
    } catch (e) {
      fail(e);
    }
  };

  const checkEditor = async () => {
    const p = parseBlueprintText(editor.text);
    if (!p.ok) return setReport({ valid: false, problems: [p.error] });
    try {
      setReport(await api.validateBlueprint(editor.name, { blueprint: p.blueprint }));
    } catch (e) {
      fail(e);
    }
  };

  const saveEditor = async () => {
    const p = parseBlueprintText(editor.text);
    if (!p.ok) return setReport({ valid: false, problems: [p.error] });
    try {
      await api.updateClusterBlueprint(editor.name, p.blueprint);
      onToast?.('Blueprint saved. The change is in the audit log.');
      setEditor(null);
      setReport(null);
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const validateStored = async (name) => {
    try {
      const r = await api.validateBlueprint(name, {});
      onToast?.(r.valid ? `${name} is valid. Nothing was created.` : `${name}: ${r.problems.join('; ')}`, !r.valid);
    } catch (e) {
      fail(e);
    }
  };

  const editProfile = async (p) => {
    const f = await askForm({ title: p ? `Edit profile ${p.name}` : 'New profile', message: 'Profiles are kept in the cluster; the change is written to the audit log.', confirmLabel: p ? 'Save' : 'Create', fields: profileFields(p) });
    if (!f) return;
    try {
      if (p) await api.updateClusterProfile(p.name, profileBody(f, p.name));
      else await api.createClusterProfile(profileBody(f));
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const exportNow = async () => {
    const f = await askForm({ title: 'Export a bundle', message: EXPORT_NOTE, confirmLabel: 'Download unsigned bundle', fields: exportFields() });
    if (!f) return;
    try {
      const r = await api.exportBundle(exportBody(f));
      downloadText(`${r.bundle ? String(f.name).trim() : 'bundle'}.unsigned.json`, `${JSON.stringify(r.bundle, null, 2)}\n`, 'application/json');
      onToast?.('Downloaded an UNSIGNED bundle. Sign it with the CLI before sharing.');
    } catch (e) {
      fail(e);
    }
  };

  return (
    <div className="chapter-page mt-page">
      <PageHero kicker="Fleet" title="Content library" lede={CL_NOTE} onRefresh={load} busy={busy !== ''} />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <div className="snap-banner-acts" role="tablist" aria-label="Content library">
          {[['drafts', 'Drafts'], ['import', 'Import bundle'], ['keys', 'Trusted keys'], ['blueprints', 'Cluster blueprints'], ['templates', 'Templates'], ['git', 'Git sources'], ['profiles', 'Profiles'], ['export', 'Export']].map(([id, label]) => (
            <button key={id} type="button" role="tab" aria-selected={tab === id} className={`btn sm ${tab === id ? '' : 'secondary'}`} onClick={() => setTab(id)}>{label}</button>
          ))}
        </div>

        {tab === 'drafts' && (
          <section className="mt-card">
            <h3><Library size={16} /> Drafts</h3>
            {drafts.length === 0 && <p className="mt-hint">No drafts. Import a bundle or sync a git source.</p>}
            {drafts.length > 0 && (
              <table className="mt-table">
                <thead><tr><th>Name</th><th>Kind</th><th>Trust</th><th>Source</th><th /></tr></thead>
                <tbody>
                  {drafts.map((d) => {
                    const t = trustInfo(d.trust);
                    return (
                      <tr key={d.id}>
                        <td className="mono">{d.name}</td>
                        <td>{d.kind}</td>
                        <td><span className={`badge-pill ${t.tone}`}>{t.label}</span></td>
                        <td>{d.source}</td>
                        <td>
                          {admin && d.kind === 'blueprint' && <button type="button" className="btn sm secondary" onClick={() => destroy(`Make ${d.name} a cluster blueprint?`, 'The blueprint is stored; deploying it stays a dry run until confirmed.', (x) => x.promoteContentDraft(d.id))}>Promote</button>}
                          {admin && d.kind === 'template' && <button type="button" className="btn sm secondary" onClick={() => destroy(`Make ${d.name} a custom template?`, 'It is stored as a custom template (a size preset with no boot image) and can then be used to create machines.', (x) => x.promoteContentDraft(d.id))}>Promote</button>}
                          {admin && <button type="button" className="btn sm secondary" onClick={() => destroy(`Delete draft ${d.name}?`, 'The draft is removed from the cluster.', (x) => x.deleteContentDraft(d.id))}>Delete</button>}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
            <p className="mt-hint">Promoting a template draft stores it as a custom template (admin). Built-in template names are refused.</p>
          </section>
        )}

        {tab === 'import' && (
          <section className="mt-card">
            <h3>Import a bundle</h3>
            <textarea aria-label="Bundle JSON" rows={10} value={text} onChange={(e) => { setText(e.target.value); setChecked(null); }} placeholder="Paste a veyron-content-bundle/v1 JSON document" />
            <div className="snap-banner-acts">
              <input type="file" accept="application/json,.json" aria-label="Bundle file" onChange={async (e) => { const f = e.target.files?.[0]; if (f) { setText(await f.text()); setChecked(null); } }} />
              {canWrite && <button type="button" className="btn sm secondary" disabled={!text.trim()} onClick={verify}>Check bundle</button>}
            </div>
            {checked?.error && <div className="ops-err" role="alert">{checked.error}{(checked.problems || []).slice(1).map((p) => <div key={p}>{p}</div>)}</div>}
            {checked && !checked.error && (
              <>
                <p>{checked.manifest.name}@{checked.manifest.version}: <span className={`badge-pill ${trustInfo(checked.trust).tone}`}>{trustInfo(checked.trust).label}</span></p>
                <p className="mt-hint">{checked.note}</p>
                {admin && !trustInfo(checked.trust).trusted && (
                  <>
                    <label><input type="checkbox" checked={allowUnsigned} onChange={(e) => setAllowUnsigned(e.target.checked)} /> Allow unsigned for this import</label>
                    {allowUnsigned && <input aria-label="Type the bundle name" placeholder={`Type ${checked.manifest.name} to confirm`} value={confirmName} onChange={(e) => setConfirmName(e.target.value)} />}
                  </>
                )}
                {admin && (
                  <button type="button" className="btn sm" disabled={!trustInfo(checked.trust).trusted && !(allowUnsigned && confirmName === checked.manifest.name)} onClick={doImport}>Import as drafts</button>
                )}
              </>
            )}
            {!admin && <p className="mt-hint">Only an admin can import. A user with write access can check a bundle.</p>}
          </section>
        )}

        {tab === 'keys' && (
          <section className="mt-card">
            <h3>Trusted keys</h3>
            {keys.length === 0 && <p className="mt-hint">No trusted keys: every bundle counts as unsigned.</p>}
            {keys.length > 0 && (
              <table className="mt-table">
                <thead><tr><th>Id</th><th>Label</th><th>Added by</th><th /></tr></thead>
                <tbody>
                  {keys.map((k) => (
                    <tr key={k.id}>
                      <td className="mono">{k.id}</td><td>{k.label}</td><td>{k.added_by}</td>
                      <td>{admin && <button type="button" className="btn sm secondary" onClick={() => destroy(`Stop trusting ${k.label}?`, 'Drafts already imported stay.', (x) => x.removeContentKey(k.id))}>Remove</button>}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
            {admin && <div className="snap-banner-acts"><button type="button" className="btn sm secondary" onClick={addKey}>Trust a key…</button></div>}
            <p className="mt-hint">Trust the public key of whoever signs your bundles. To sign your own, use the Export tab (unsigned bundle) and veyron bundle-keygen / bundle-sign on your own machine.</p>
          </section>
        )}

        {tab === 'blueprints' && (
          <section className="mt-card">
            <h3>Cluster blueprints</h3>
            <table className="mt-table">
              <thead><tr><th>Name</th><th>VMs</th><th>Origin</th><th>Description</th><th /></tr></thead>
              <tbody>
                {blueprints.map((b) => (
                  <tr key={b.name}>
                    <td className="mono">{b.name}</td><td>{b.vms}</td><td>{b.builtin ? 'Built in' : 'Cluster'}</td><td>{b.description}</td>
                    <td>
                      {canWrite && <button type="button" className="btn sm secondary" onClick={() => showPlan(b.name)}>Plan…</button>}
                      {canWrite && <button type="button" className="btn sm secondary" onClick={() => validateStored(b.name)}>Validate</button>}
                      {canWrite && <button type="button" className="btn sm secondary" onClick={() => showApplies(b.name)}>Applies…</button>}
                      {canWrite && !b.builtin && <button type="button" className="btn sm secondary" onClick={() => openEditor(b.name)}>Edit…</button>}
                      {canWrite && !b.builtin && <button type="button" className="btn sm secondary" onClick={() => destroy(`Delete blueprint ${b.name}?`, 'Machines already created from it stay.', (x) => x.deleteClusterBlueprint(b.name))}>Delete</button>}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {editor && (
              <div>
                <h4>Edit {editor.name}</h4>
                <textarea aria-label="Blueprint JSON" rows={16} value={editor.text} onChange={(e) => { setEditor({ ...editor, text: e.target.value }); setReport(null); }} />
                <div className="snap-banner-acts">
                  <button type="button" className="btn sm secondary" onClick={checkEditor}>Validate</button>
                  <button type="button" className="btn sm" onClick={saveEditor}>Save</button>
                  <button type="button" className="btn sm secondary" onClick={() => { setEditor(null); setReport(null); }}>Cancel</button>
                </div>
                {report && (report.valid
                  ? <p className="mt-hint">Valid. Nothing was created or stored.</p>
                  : <div className="ops-err" role="alert">{(report.problems || []).map((p) => <div key={p}>{p}</div>)}</div>)}
              </div>
            )}
            {applyResult && (
              <div role="status">
                <h4>Apply of {applyResult.name}: {applyResult.complete ? 'complete' : 'failed in part'}</h4>
                <p>Created {(applyResult.outcome?.created || []).length}: {(applyResult.outcome?.created || []).join(', ') || 'none'}</p>
                {(applyResult.outcome?.failed || []).map((f) => <div key={f.vm} className="ops-err">{f.vm}: {f.reason}</div>)}
                {applyResult.recorded === false && <div className="ops-err">The apply record could not be stored ({applyResult.recordError}); a rollback is not possible.</div>}
                {rollbackOffer(applyResult) && (
                  <>
                    <p className="mt-hint">Nothing was rolled back. The machines that were created stay until you roll back this apply (apply {applyResult.applyId}).</p>
                    {admin && <button type="button" className="btn sm secondary" onClick={() => planRollback(applyResult.name, applyResult.applyId)}>Roll back…</button>}
                    {!admin && <p className="mt-hint">Only an admin can roll back.</p>}
                  </>
                )}
              </div>
            )}
            {applies && (
              <div>
                <h4>Recent applies of {applies.name}</h4>
                {applies.rows.length === 0 && <p className="mt-hint">None recorded.</p>}
                {applies.rows.length > 0 && (
                  <table className="mt-table">
                    <thead><tr><th>Id</th><th>When</th><th>Namespace</th><th>Created</th><th>Failed</th><th /></tr></thead>
                    <tbody>
                      {applies.rows.map((r) => (
                        <tr key={r.id}>
                          <td className="mono">{r.id}</td><td>{r.at}</td><td>{r.namespace}</td><td>{r.created.length}</td><td>{r.failed.length}</td>
                          <td>
                            {r.rollback && <span className="badge-pill warn">Rolled back</span>}
                            {admin && r.rollbackOffered && <button type="button" className="btn sm secondary" onClick={() => planRollback(applies.name, r.id)}>Roll back…</button>}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )}
              </div>
            )}
            {rbPlan && (
              <div role="status">
                <h4>Rollback of {rbPlan.apply_id} (plan {rbPlan.hash.slice(0, 12)})</h4>
                <p>Dry run: nothing has been deleted. Only the machines below are removed, and only if they still have the recorded UID and this apply's label.</p>
                <ul>{rbPlan.will_delete.map((c) => <li key={c.name}>Will delete <span className="mono">{c.name}</span> (uid {c.uid.slice(0, 8)})</li>)}</ul>
                {rbPlan.skipped.length > 0 && <ul>{rbPlan.skipped.map((s) => <li key={s.vm}>Leaves <span className="mono">{s.vm}</span>: {s.reason}</li>)}</ul>}
                {admin && rbPlan.will_delete.length > 0 && <button type="button" className="btn sm" onClick={runRollback}>Delete these machines…</button>}
                <button type="button" className="btn sm secondary" onClick={() => setRbPlan(null)}>Close</button>
              </div>
            )}
            {plan && (
              <div>
                <h4>Plan for {plan.name} (hash {plan.hash.slice(0, 12)})</h4>
                <ol>{plan.steps.map((s) => <li key={s.vm}><span className="mono">{s.vm}</span> from {s.template}, {s.cpus} cpu, {s.memory}, disk {s.disk}</li>)}</ol>
                <p className="mt-hint">Dry run: nothing has been created.</p>
                {canWrite && <button type="button" className="btn sm" onClick={applyPlan}>Create these machines…</button>}
              </div>
            )}
          </section>
        )}

        {tab === 'templates' && (
          <section className="mt-card">
            <h3>Custom templates</h3>
            <p className="mt-hint">{TEMPLATE_NOTE}</p>
            {templates.length === 0 && <p className="mt-hint">No custom templates. The built-in templates are listed under Machines &gt; Create.</p>}
            {templates.length > 0 && (
              <table className="mt-table">
                <thead><tr><th>Name</th><th>Origin</th><th>CPU</th><th>Memory</th><th>Disk</th><th>Description</th><th /></tr></thead>
                <tbody>
                  {templates.map((t) => (
                    <tr key={t.name}>
                      <td className="mono">{t.name}</td><td><span className="badge-pill warn">Custom</span></td><td>{t.cpu}</td><td>{t.memory}</td><td>{t.disk}</td><td>{t.description}</td>
                      <td>{admin && <button type="button" className="btn sm secondary" onClick={() => destroy(`Delete custom template ${t.name}?`, 'Machines already made from it stay; blueprints that name it can no longer be planned.', (x) => x.deleteCustomTemplate(t.name))}>Delete</button>}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
            {admin ? <div className="snap-banner-acts"><button type="button" className="btn sm secondary" onClick={addTemplate}>New template…</button></div> : <p className="mt-hint">Only an admin can create or delete templates.</p>}
          </section>
        )}

        {tab === 'profiles' && (
          <section className="mt-card">
            <h3>Cluster profiles</h3>
            <table className="mt-table">
              <thead><tr><th>Name</th><th>CPU</th><th>Memory</th><th>Disk</th><th>Origin</th><th /></tr></thead>
              <tbody>
                {profiles.map(({ profile: p, builtin }) => (
                  <tr key={p.name}>
                    <td className="mono">{p.name}</td><td>{p.cpu_cores}</td><td>{p.memory}</td><td>{p.disk_size}</td><td>{builtin ? 'Built in' : 'Cluster'}</td>
                    <td>
                      {canWrite && !builtin && <button type="button" className="btn sm secondary" onClick={() => editProfile(p)}>Edit…</button>}
                      {canWrite && !builtin && <button type="button" className="btn sm secondary" onClick={() => destroy(`Delete profile ${p.name}?`, 'Blueprints that name it can no longer be planned.', (x) => x.deleteClusterProfile(p.name))}>Delete</button>}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {canWrite && <div className="snap-banner-acts"><button type="button" className="btn sm secondary" onClick={() => editProfile(null)}>New profile…</button></div>}
          </section>
        )}

        {tab === 'export' && (
          <section className="mt-card">
            <h3>Export a bundle</h3>
            <p className="mt-hint">{EXPORT_NOTE}</p>
            {admin ? <div className="snap-banner-acts"><button type="button" className="btn sm secondary" onClick={exportNow}>Export unsigned bundle…</button></div> : <p className="mt-hint">Only an admin can export.</p>}
          </section>
        )}

        {tab === 'git' && (
          <section className="mt-card">
            <h3>Git template sources</h3>
            <p className="mt-hint">{GIT_NOTE}</p>
            {sources.length === 0 && <p className="mt-hint">No sources.</p>}
            {sources.length > 0 && (
              <table className="mt-table">
                <thead><tr><th>Name</th><th>URL</th><th>Ref</th><th>Pinned commit</th><th /></tr></thead>
                <tbody>
                  {sources.map((s) => (
                    <tr key={s.name}>
                      <td className="mono">{s.name}</td><td>{s.url}</td><td>{s.reference}</td><td className="mono">{s.pinned_sha ? s.pinned_sha.slice(0, 12) : 'not pinned'}</td>
                      <td>
                        {admin && <button type="button" className="btn sm secondary" disabled={busy === 'sync'} onClick={() => sync(s.name, true)}>Check</button>}
                        {admin && <button type="button" className="btn sm secondary" disabled={busy === 'sync'} onClick={() => sync(s.name, false)}>Sync</button>}
                        {admin && <button type="button" className="btn sm secondary" onClick={() => destroy(`Remove source ${s.name}?`, 'Its drafts stay.', (x) => x.removeGitSource(s.name))}>Remove</button>}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
            {admin && <div className="snap-banner-acts"><button type="button" className="btn sm secondary" onClick={addSource}>Add source…</button></div>}
          </section>
        )}
      </div>
    </div>
  );
}
