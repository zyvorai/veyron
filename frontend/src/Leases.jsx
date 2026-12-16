import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm, askConfirm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { LEASE_NOTE, extendFields, leaseBody, leaseFields, leftText } from './leases.js';

/** Machine leases above the table on the Machine leases page. Changing them needs write access. */
export function Leases({ role, onToast, onChanged }) {
  const admin = normRole(role) === 'admin';
  const canEdit = admin || normRole(role) === 'write';
  const [state, setState] = useState({ leases: null, error: '' });

  const load = useCallback(async () => {
    try {
      const r = await api.listLeases();
      setState({ leases: r.leases || [], error: '' });
    } catch (e) {
      setState({ leases: null, error: e.message || String(e) });
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const fail = (e) => onToast?.(e.message || String(e), true);
  const refresh = async () => {
    await load();
    onChanged?.();
  };

  const setLease = async (l) => {
    const form = await askForm({
      title: l ? `Lease for ${l.name}` : 'Set a machine lease',
      message: LEASE_NOTE,
      confirmLabel: 'Set lease',
      fields: leaseFields({ admin, namespace: l?.namespace, name: l?.name }),
    });
    if (!form) return;
    if (form.action === 'delete') {
      const ok = await askConfirm({
        title: `Delete ${form.name} when the lease ends?`,
        message: `${form.namespace}/${form.name} and its disk are deleted ${form.hours} hours from now unless someone extends or clears the lease.`,
        confirmLabel: 'Set a deleting lease',
        danger: true,
      });
      if (ok !== true) return;
    }
    try {
      await api.setLease(form.namespace, form.name, leaseBody(form));
      await refresh();
      onToast?.(`Lease set on ${form.name}`);
    } catch (e) {
      fail(e);
    }
  };

  const extend = async (l) => {
    const form = await askForm({ title: `Extend ${l.name}`, confirmLabel: 'Extend', fields: extendFields() });
    if (!form) return;
    try {
      await api.extendLease(l.namespace, l.name, { hours: Number(form.hours) });
      await refresh();
    } catch (e) {
      fail(e);
    }
  };

  const clear = async (l) => {
    try {
      const done = await confirmDestroy(
        { title: `Remove the lease on ${l.name}?`, message: 'The machine is no longer stopped on a schedule. It is left as it is.', confirmLabel: 'Remove lease' },
        (d) => d.clearLease(l.namespace, l.name),
      );
      if (done) await refresh();
    } catch (e) {
      fail(e);
    }
  };

  const { leases, error } = state;
  return (
    <section className="page-snap-banner" aria-label="Machine leases">
      <div className="snap-banner info">
        <b>Machine leases</b>
        {error && <p role="alert">Couldn’t load leases. {error}</p>}
        {!error && leases === null && <p>Loading…</p>}
        {leases?.length === 0 && <p>No machine has a lease. {LEASE_NOTE}</p>}
        {leases?.map((l) => (
          <div key={`${l.namespace}/${l.name}`}>
            <p>
              <span className="mono">{l.namespace}/{l.name}</span>: {l.state === 'active' ? `ends in ${leftText(l.secondsLeft)}` : l.state === 'invalid' ? 'lease is not readable' : 'lease ended'}
              {', then '}{l.action === 'delete' ? 'deleted' : 'stopped'}
              {l.note ? `. ${l.note}` : ''}
            </p>
            {canEdit && (
              <div className="snap-banner-acts">
                <button type="button" className="btn sm secondary" onClick={() => extend(l)}>Extend</button>
                <button type="button" className="btn sm secondary" onClick={() => setLease(l)}>Change</button>
                <button type="button" className="btn sm secondary" onClick={() => clear(l)}>Remove lease</button>
              </div>
            )}
          </div>
        ))}
        {canEdit ? (
          <div className="snap-banner-acts">
            <button type="button" className="btn sm secondary" onClick={() => setLease(null)}>Set a lease</button>
          </div>
        ) : (
          <small>Only a user with write access can set or change leases.</small>
        )}
      </div>
    </section>
  );
}
