import { useCallback, useEffect, useMemo, useState } from 'react';
import { api } from './api.js';
import { confirmDestroy } from './destructive.js';
import {
  FIELDS, LR_FIELDS, belowUsage, formFromHard, hardFromForm, lrFormFromItem, lrItemFromForm, usageBars, validateForm, validateLrForm,
} from './quotaMath.js';

/** Inspector "Quota" tab: usage bars and an editable limits form for one project (namespace). */
export function QuotaEditor({ row, onDone }) {
  const hard = useMemo(() => row.hard || {}, [row.hard]);
  const used = row.used || {};
  const [form, setForm] = useState(() => formFromHard(hard));
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState('');
  const [forceable, setForceable] = useState(false);
  const required = row.tenant && row.name === 'tenant-quota' ? ['cpu', 'memory', 'gpu', 'vms'] : [];
  const errs = validateForm(form, { required });
  const low = belowUsage(form, used, hard);
  const dirty = JSON.stringify(hardFromForm(form, hard)) !== JSON.stringify(hard);
  const bars = usageBars(hard, used);

  useEffect(() => {
    setForm(formFromHard(hard));
    setErr('');
    setForceable(false);
  }, [hard, row.id]);

  async function save(force) {
    setBusy(true);
    setErr('');
    try {
      const next = hardFromForm(form, hard);
      if (row.noQuota) await api.createQuota(row.ns, { hard: next });
      else await api.updateQuota(row.ns, row.name, { hard: next, force: !!force });
      onDone?.(`Quota ${row.noQuota ? 'created' : 'updated'} for ${row.ns}`);
    } catch (e) {
      setErr(e.message);
      setForceable(e.status === 409 && /below current usage/.test(e.message));
    } finally {
      setBusy(false);
    }
  }

  async function remove() {
    setErr('');
    try {
      const ok = await confirmDestroy(
        { title: `Remove quota ${row.name}?`, message: `Remove quota ${row.name} from ${row.ns}? The project becomes unlimited.`, confirmLabel: 'Remove' },
        async (d) => {
          setBusy(true);
          await d.deleteQuota(row.ns, row.name);
        },
      );
      if (!ok) return;
      onDone?.(`Quota ${row.name} removed`);
    } catch (e) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="form quota-ed">
      {bars.length > 0 && (
        <div className="qbars">
          {bars.map((b) => (
            <div key={b.id} className="qbar" data-level={b.level}>
              <span>{b.label}</span>
              <div className="qtrack" role="progressbar" aria-valuenow={b.pct} aria-valuemin={0} aria-valuemax={100} aria-label={`${b.label} usage`}>
                <i style={{ width: `${b.pct}%` }} />
              </div>
              <small className="mono">
                {b.used} / {b.limit}
              </small>
            </div>
          ))}
        </div>
      )}
      {row.usageSource === 'kubernetes+machines' && (
        <small className="yaml-hint">CPU, memory and GPU usage is summed from this project&apos;s Machines (Kubernetes only counts pods).</small>
      )}
      <small className="yaml-hint">
        {row.tenant
          ? 'CPU, memory and GPU are checked when a VM is created, cloned or resized (including hot-plug and YAML edits) through Veyron. kubectl and the Kairon dashboard are not checked; a Kairon MachineQuota covers those.'
          : 'This is not a Veyron tenant: Kubernetes enforces the VM count only. Nothing enforces these CPU and memory limits on VMs; use a Kairon MachineQuota for that.'}
      </small>
      {FIELDS.map((f) => (
        <div className="frow" key={f.id}>
          <label htmlFor={`q-${f.id}`}>{f.label}</label>
          <input
            id={`q-${f.id}`}
            className="mono"
            value={form[f.id]}
            placeholder={f.hint}
            aria-invalid={!!errs[f.id]}
            onChange={(e) => setForm({ ...form, [f.id]: e.target.value })}
          />
          {errs[f.id] && <small className="yaml-msg err">{errs[f.id]}</small>}
        </div>
      ))}
      {low.length > 0 && (
        <p className="yaml-msg err" role="alert">
          Below current usage: {low.map((l) => `${l.label} ${l.limit} < ${l.used}`).join(', ')}
        </p>
      )}
      {err && <p className="yaml-msg err" role="alert">{err}</p>}
      <div className="yaml-acts">
        {!row.noQuota && !(row.tenant && row.name === 'tenant-quota') && (
          <button type="button" className="btn sm danger" disabled={busy} onClick={remove}>
            Remove
          </button>
        )}
        {forceable && (
          <button type="button" className="btn sm" disabled={busy} onClick={() => save(true)}>
            Apply anyway
          </button>
        )}
        <button
          type="button"
          className="btn sm primary"
          disabled={busy || !dirty || Object.keys(errs).length > 0 || (low.length > 0 && !forceable)}
          onClick={() => save(false)}
        >
          {row.noQuota ? 'Create quota' : 'Save'}
        </button>
      </div>
    </div>
  );
}

/** Inspector "Limits" tab: default and bounds for container cpu/memory in the project's LimitRange. */
export function LimitRangeEditor({ row, onDone }) {
  const ns = row.ns;
  const [lr, setLr] = useState(null);
  const [form, setForm] = useState(lrFormFromItem());
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState('');

  const load = useCallback(async () => {
    setLoading(true);
    setErr('');
    try {
      const list = await api.listLimitRanges(ns);
      const first = list[0] || null;
      setLr(first);
      setForm(lrFormFromItem(first?.limits?.find((l) => l.type === 'Container')));
    } catch (e) {
      setErr(e.message);
    } finally {
      setLoading(false);
    }
  }, [ns]);

  useEffect(() => {
    load();
  }, [load]);

  const problems = validateLrForm(form);
  const others = (lr?.limits || []).filter((l) => l.type !== 'Container');
  const baseItem = lr?.limits?.find((l) => l.type === 'Container') || {};

  async function save() {
    setBusy(true);
    setErr('');
    try {
      const container = lrItemFromForm(form, baseItem);
      const limits = [...others, container];
      if (lr) await api.updateLimitRange(ns, lr.name, { limits });
      else await api.createLimitRange(ns, { limits });
      onDone?.(`Limits saved for ${ns}`);
      await load();
    } catch (e) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  }

  async function remove() {
    try {
      const ok = await confirmDestroy(
        { title: `Remove limit range ${lr.name}?`, message: `Remove limit range ${lr.name} from ${ns}?`, confirmLabel: 'Remove' },
        async (d) => {
          setBusy(true);
          await d.deleteLimitRange(ns, lr.name);
        },
      );
      if (!ok) return;
      onDone?.(`Limit range ${lr.name} removed`);
      await load();
    } catch (e) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  }

  if (loading) return <div className="form"><div className="frow"><span className="mono">Loading…</span></div></div>;

  return (
    <div className="form quota-ed">
      <small className="yaml-hint">
        Applies to pods in {ns}. Kairon Machines are not pods, so use the quota and the Machine size for VMs; limit ranges shape containers and sandboxes.
      </small>
      {LR_FIELDS.map(([f, r, label]) => (
        <div className="frow" key={`${f}.${r}`}>
          <label htmlFor={`lr-${f}-${r}`}>{label}</label>
          <input
            id={`lr-${f}-${r}`}
            className="mono"
            value={form[`${f}.${r}`]}
            placeholder={r === 'cpu' ? 'e.g. 500m' : 'e.g. 512Mi'}
            onChange={(e) => setForm({ ...form, [`${f}.${r}`]: e.target.value })}
          />
        </div>
      ))}
      {problems.map((p) => (
        <p key={p} className="yaml-msg err">{p}</p>
      ))}
      {err && <p className="yaml-msg err" role="alert">{err}</p>}
      <div className="yaml-acts">
        {lr && (
          <button type="button" className="btn sm danger" disabled={busy} onClick={remove}>
            Remove
          </button>
        )}
        <button type="button" className="btn sm primary" disabled={busy || problems.length > 0} onClick={save}>
          {lr ? 'Save' : 'Create limit range'}
        </button>
      </div>
    </div>
  );
}
