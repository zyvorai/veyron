// Lists and actions for things the API could do and no page showed: imports, instance types, API keys,
// Atlas snapshots, a notification test and a machine's forks.

import { useCallback, useContext, useEffect, useState } from 'react';
import { groupsError, keyRequest, keySummary } from './apiKeyForm.js';
import { reviewItems, reviewNote } from './accessReview.js';
import { api, unwrap } from './api.js';
import { confirmDestroy, deletePrompt } from './destructive.js';
import { askForm, askText, notice } from './Dialogs.jsx';
import { RoleContext, canMutate, normRole } from './roles.js';
import { diagnose } from './remedies.js';
import { runRemedy } from './remedyRun.js';
import { vmHash } from './routes.js';
import './remedy.css';

const listOfItems = (resp, key) => {
  const v = unwrap(resp);
  if (Array.isArray(v)) return v;
  return v?.[key] || [];
};

const NAME_RE = /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/;
const nameCheck = (v) => (NAME_RE.test(String(v).trim()) ? null : '1-63 lowercase letters, digits or dashes');

/**
 * A short list with buttons. `items` maps the loaded data to
 * { key, title, sub, link, actions: [{ label, run }] }; `run` resolves to a message, or null when cancelled.
 */
export function ManagedList({ title, note, load, items, header = [], empty, hideWhenEmpty, onChanged }) {
  const [data, setData] = useState(null);
  const [err, setErr] = useState('');
  const [msg, setMsg] = useState('');
  const [busy, setBusy] = useState(false);

  const reload = useCallback(async () => {
    try {
      setData(await load());
      setErr('');
    } catch (e) {
      setData(null);
      setErr(e?.message || String(e));
    }
  }, [load]);

  useEffect(() => {
    reload();
  }, [reload]);

  const press = async (a) => {
    setBusy(true);
    setErr('');
    setMsg('');
    try {
      const message = await a.run();
      if (message === null) return;
      await reload();
      setMsg(message);
      onChanged?.();
    } catch (e) {
      setErr(e?.message || String(e));
    } finally {
      setBusy(false);
    }
  };

  const rows = data == null ? [] : items(data);
  if (hideWhenEmpty && !err && !msg && !rows.length) return null;
  const button = (a) => (
    <button type="button" key={a.label} className="btn sm secondary" disabled={busy} onClick={() => press(a)}>{a.label}</button>
  );

  return (
    <section className="mlist" aria-label={title}>
      <header>
        <h2>{title}</h2>
        {header.map(button)}
        <button type="button" className="btn sm secondary" onClick={reload}>Refresh</button>
      </header>
      {note && <p>{note}</p>}
      {err && <div className="ops-err" role="alert">{err}</div>}
      {msg && <p role="status">{msg}</p>}
      {data == null && !err ? <p>Loading…</p> : !rows.length && !err ? <p>{empty}</p> : (
        <ul>
          {rows.map((r) => (
            <li key={r.key}>
              <div>
                {r.link ? <a href={r.link}>{r.title}</a> : <b>{r.title}</b>}
                <small>{r.sub}</small>
              </div>
              {(r.actions || []).map(button)}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

// ---------------------------------------------------------------- imports

const loadImports = async () => listOfItems(await api.listImports('all'), 'imports');

export function ImportsPanel({ onChanged }) {
  const write = canMutate(useContext(RoleContext));
  return (
    <ManagedList
      title="Disk image imports"
      note="Machines created through the import API (for example from another hypervisor)."
      load={loadImports}
      hideWhenEmpty
      onChanged={onChanged}
      empty="No imports."
      items={(list) => list.map((m) => {
        const row = { ns: m.namespace, name: m.name };
        const why = diagnose(m.message);
        return {
          key: `${m.namespace}/${m.name}`,
          title: `${m.namespace}/${m.name}`,
          link: vmHash(m.namespace, m.name),
          sub: [m.phase, why?.title, m.message, m.image_url].filter(Boolean).join(' · '),
          actions: write && m.retryable ? [
            { label: 'Retry…', run: () => runRemedy({ id: 'retry-import', row }) },
            {
              label: 'Delete…',
              run: async () => ((await confirmDestroy(
                deletePrompt('failed import', [row], { note: 'The machine it created and anything on its disk are removed. This cannot be undone.' }),
                (d) => d.deleteImport(m.namespace, m.name),
              )) ? `Deleted ${m.name}` : null),
            },
          ] : [],
        };
      })}
    />
  );
}

// ---------------------------------------------------------------- instance types

export function InstanceTypesPanel() {
  const write = canMutate(useContext(RoleContext));
  const [ns, setNs] = useState('default');
  const load = useCallback(async () => listOfItems(await api.listInstanceTypes(ns), 'items'), [ns]);

  const create = async () => {
    const v = await askForm({
      title: 'New instance type',
      message: `A reusable machine size in namespace ${ns}.`,
      confirmLabel: 'Create',
      fields: [
        { name: 'name', label: 'Name', validate: nameCheck },
        { name: 'cpu', label: 'vCPUs', defaultValue: '2', validate: (x) => (/^[1-9]\d{0,2}$/.test(x.trim()) ? null : 'A whole number') },
        { name: 'memory', label: 'Memory', defaultValue: '4Gi', validate: (x) => (/^[1-9]\d*(Mi|Gi)$/.test(x.trim()) ? null : 'For example 4Gi') },
      ],
    });
    if (!v) return null;
    await api.createInstanceType({ name: v.name.trim(), namespace: ns, cpu: Number(v.cpu), memory: v.memory.trim() });
    return `Created ${v.name.trim()}`;
  };

  const header = [
    {
      label: `Namespace: ${ns}`,
      run: async () => {
        const next = await askText({ title: 'Show instance types of', message: 'Namespace', defaultValue: ns, confirmLabel: 'Show' });
        if (next?.trim()) setNs(next.trim());
        return null;
      },
    },
    ...(write ? [
      { label: 'New…', run: create },
      {
        label: 'Install built-in sizes',
        run: async () => {
          const r = unwrap(await api.seedInstanceTypes(ns));
          return `${r?.created?.length || 0} installed, ${r?.existing?.length || 0} already there`;
        },
      },
    ] : []),
  ];

  return (
    <ManagedList
      title="Instance types"
      load={load}
      header={header}
      empty="No instance types."
      items={(list) => list.map((t) => ({
        key: t.name,
        title: t.name,
        sub: [`${t.cpus} vCPU`, t.memory, t.builtin ? 'built-in' : 'custom', t.installed ? 'installed' : 'installed on first use'].join(' · '),
        actions: write && t.installed ? [{
          label: 'Delete…',
          run: async () => ((await confirmDestroy(
            deletePrompt('instance type', [t], { note: `It is removed from namespace ${ns}. Machines that reference it may fail to reconcile.` }),
            (d) => d.deleteInstanceType(t.name, ns),
          )) ? `Deleted ${t.name}` : null),
        }] : [],
      }))}
    />
  );
}

// ---------------------------------------------------------------- API keys

const loadKeys = () => api.listApiKeys();

export function ApiKeysPanel() {
  const admin = normRole(useContext(RoleContext)) === 'admin';
  const [secret, setSecret] = useState(null);
  if (!admin) return null;

  const create = async () => {
    const v = await askForm({
      title: 'New API key',
      message: 'The key is shown once, here, after it is created.',
      confirmLabel: 'Create',
      fields: [
        { name: 'name', label: 'Name', validate: (x) => (x.trim() ? null : 'Required') },
        { name: 'role', label: 'Role', defaultValue: 'readonly', options: [{ value: 'readonly', label: 'Read only' }, { value: 'write', label: 'Write' }, { value: 'admin', label: 'Admin' }] },
        { name: 'days', label: 'Expires after (days)', defaultValue: '90', validate: (x) => (/^[1-9]\d{0,3}$/.test(x.trim()) ? null : 'A number of days') },
        { name: 'scopes', label: 'Namespaces (comma separated, empty for all)', required: false },
        { name: 'groups', label: 'Route groups (comma separated: vms:read, vms:write, backups, network, storage, costs; empty for all)', required: false, validate: groupsError },
      ],
    });
    if (!v) return null;
    const made = await api.createApiKey(keyRequest(v));
    setSecret({ name: made.name, key: made.key });
    return `Created ${made.name}`;
  };

  return (
    <>
      {secret && (
        <div className="rem warn" role="alert">
          <b>Copy the key for {secret.name} now</b>
          <p>It cannot be shown again.</p>
          <code className="mono mlist-secret">{secret.key}</code>
          <div className="rem-acts">
            <button type="button" className="btn sm secondary" onClick={() => navigator.clipboard?.writeText(secret.key).catch(() => {})}>Copy</button>
            <button type="button" className="btn sm secondary" onClick={() => setSecret(null)}>I have saved it</button>
          </div>
        </div>
      )}
      <ManagedList
        title="API keys"
        note="For scripts and CI. A key acts with its role, in its namespaces."
        load={loadKeys}
        header={[{ label: 'New key…', run: create }]}
        empty="No API keys."
        items={(list) => list.map((k) => ({
          key: k.id,
          title: k.name,
          sub: keySummary(k),
          actions: k.status === 'revoked' ? [] : [{
            label: 'Revoke…',
            run: async () => ((await confirmDestroy(
              deletePrompt('API key', [k], { verb: 'Revoke', note: 'Anything using it stops working. This cannot be undone.' }),
              (d) => d.revokeApiKey(k.id),
            )) ? `Revoked ${k.name}` : null),
          }],
        }))}
      />
    </>
  );
}

// ---------------------------------------------------------------- Access review

const loadReview = () => api.accessReview();

/** What needs a look among the API keys and local admins. Read-only; Admin only. */
export function AccessReviewPanel() {
  const admin = normRole(useContext(RoleContext)) === 'admin';
  const [note, setNote] = useState('');
  const load = useCallback(async () => {
    const r = await loadReview();
    setNote(reviewNote(r));
    return r;
  }, []);
  if (!admin) return null;
  return (
    <ManagedList
      title="Access review"
      note={note || 'Reading the keys and users…'}
      load={load}
      empty="Nothing needs a look."
      items={reviewItems}
    />
  );
}

// ---------------------------------------------------------------- Atlas snapshots

const loadAtlas = () => api.listAtlasSnapshots();

async function provision(kind, snap) {
  const verb = kind === 'restore' ? 'Restore' : 'Clone';
  const v = await askForm({
    title: `${verb} Atlas snapshot ${snap.name || snap.id}`,
    message: 'Atlas creates a new volume from the snapshot. No existing volume or machine is changed.',
    confirmLabel: verb,
    fields: [
      { name: 'name', label: 'New volume name', validate: nameCheck },
      { name: 'namespace', label: 'Namespace', defaultValue: 'default', validate: nameCheck },
    ],
  });
  if (!v) return null;
  const call = kind === 'restore' ? api.restoreAtlasSnapshot : api.cloneAtlasSnapshot;
  const job = unwrap(await call(snap.id || snap.snapshot_id, { name: v.name.trim(), namespace: v.namespace.trim() }));
  return `${verb} accepted by Atlas${job?.id ? ` (job ${job.id})` : ''}; it runs in the background`;
}

export function AtlasSnapshotsPanel({ onChanged }) {
  const role = useContext(RoleContext);
  if (!canMutate(role)) return null;
  const admin = normRole(role) === 'admin';
  return (
    <ManagedList
      title="Atlas snapshot actions"
      load={loadAtlas}
      onChanged={onChanged}
      empty="No Atlas snapshots."
      items={(list) => list.map((s) => {
        const id = s.id || s.snapshot_id;
        const row = { name: s.name || id };
        return {
          key: id,
          title: row.name,
          sub: [s.state || s.status, s.volume_id].filter(Boolean).join(' · '),
          actions: [
            ...(admin ? [{ label: 'Restore…', run: () => provision('restore', s) }] : []),
            { label: 'Clone…', run: () => provision('clone', s) },
            {
              label: 'Delete…',
              run: async () => ((await confirmDestroy(deletePrompt('Atlas snapshot', [row]), (d) => d.deleteAtlasSnapshot(id))) ? `Delete of ${row.name} accepted` : null),
            },
          ],
        };
      })}
    />
  );
}

// ---------------------------------------------------------------- notifications

export function NotificationTest() {
  const role = useContext(RoleContext);
  const [result, setResult] = useState('');
  if (!canMutate(role)) return null;
  const send = async () => {
    setResult('Sending…');
    try {
      const r = await api.testNotifications();
      const list = r?.results || [];
      if (!list.length) {
        setResult('');
        await notice({ title: 'No notification channel is configured', message: 'Nothing was sent. A cluster administrator adds a channel in the Veyron deployment’s settings (see docs/integrations.md).', confirmLabel: 'OK' });
        return;
      }
      setResult(list.map((x) => `${x.channel}: ${x.success ? 'delivered' : 'failed'}`).join(' · '));
    } catch (e) {
      setResult(e?.message || String(e));
    }
  };
  return (
    <p>
      <button type="button" className="btn sm secondary" onClick={send}>Send a test notification</button>{' '}
      <span role="status">{result}</span>
    </p>
  );
}

// ---------------------------------------------------------------- forks

export function ForksList({ ns, name }) {
  const load = useCallback(async () => (await api.vmForks(ns, name))?.forks || [], [ns, name]);
  return (
    <ManagedList
      title="Live forks of this machine"
      load={load}
      hideWhenEmpty
      empty="No forks."
      items={(list) => list.map((f) => ({
        key: f.name,
        title: f.name,
        link: vmHash(f.namespace || ns, f.name),
        sub: [f.phase, f.node, f.message].filter(Boolean).join(' · '),
      }))}
    />
  );
}
