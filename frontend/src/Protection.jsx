import { useCallback, useEffect, useState } from 'react';
import { api, unwrap } from './api.js';
import { confirmDestroy, deletePrompt } from './destructive.js';
import { retentionLabel, protectionState } from './snapshotSchedules.js';
import { askConfirm, askText, notice } from './Dialogs.jsx';
import { SnapshotBanner, loadCapabilities, useCapabilities } from './SnapshotBanner.jsx';
import { canRestore, machineEntry, mechanismFor, protectionRows, quiesceHint, restorePlan, snapshotFailure, validMachineName } from './snapshotCaps.js';

/** "name · Failed: reason" for a recent snapshot; a failed one is never shown as ready or pending. */
export function snapshotLine(s) {
  const state = s.ready ? 'ready' : s.phase || 'pending';
  return `${s.name} · ${state}${s.reason && !s.ready ? `: ${s.reason}` : ''}`;
}

/** Inspector tab: snapshots of both kinds, schedules covering the VM, and what is missing. */
export function VmProtection({ row, canWrite }) {
  const ns = row.ns || 'default';
  const caps = useCapabilities();
  const [policy, setPolicy] = useState(null);
  const [snaps, setSnaps] = useState([]);
  const [err, setErr] = useState('');
  const [msg, setMsg] = useState('');
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    setErr('');
    try {
      setPolicy(await api.vmSnapshotPolicy(ns, row.name));
    } catch (e) {
      setErr(e?.status === 501 ? 'Scheduled snapshots need the Kairon backend.' : e?.message || String(e));
    }
    try {
      setSnaps(protectionRows(await api.listVmSnapshots(ns, row.name)));
    } catch {
      setSnaps([]);
    }
  }, [ns, row.name]);

  useEffect(() => {
    load();
  }, [load]);

  const take = async () => {
    setBusy(true);
    setErr('');
    setMsg('');
    try {
      const r = unwrap(await api.createSnapshot(ns, row.name));
      setMsg(r?.message || 'Snapshot created.');
      await loadCapabilities(true).catch(() => {});
      await load();
    } catch (e) {
      const f = snapshotFailure(e);
      if (f.blocking) await notice({ title: f.title, message: f.message, confirmLabel: 'OK' });
      else setErr(f.message);
    } finally {
      setBusy(false);
    }
  };

  const restore = async (s) => {
    const r0 = { ...s, vm: row.name };
    if (!canRestore(r0)) {
      setErr(`${s.name} is ${s.status}${s.reason ? `: ${s.reason}` : ''}; only a Ready snapshot can be restored.`);
      return;
    }
    const plan = restorePlan(r0);
    let newName;
    if (plan.askName) {
      const v = await askText({ title: plan.title, message: `${plan.message}\n\nName for the new machine:`, defaultValue: plan.defaultName, confirmLabel: plan.confirmLabel });
      if (!v) return;
      if (!validMachineName(v.trim())) {
        setErr('Use 1-63 lowercase letters, digits or dashes for the machine name.');
        return;
      }
      newName = v.trim();
    } else if (!(await askConfirm({ title: plan.title, message: `${plan.message}\n\n${plan.hint}`, confirmLabel: plan.confirmLabel, danger: plan.danger }))) {
      return;
    }
    try {
      setMsg(unwrap(await api.restoreSnapshot(ns, s.name, newName))?.message || `Restore of ${s.name} started.`);
      await load();
    } catch (e) {
      setErr(e?.message || String(e));
    }
  };

  const remove = async (s) => {
    try {
      let r;
      const ok = await confirmDestroy(deletePrompt(s.type.toLowerCase(), [s]), async (d) => {
        r = unwrap(await d.deleteSnapshot(ns, s.name));
      });
      if (!ok) return;
      setMsg(r?.note || `Deleted ${s.name}.`);
      await load();
    } catch (e) {
      setErr(e?.message || String(e));
    }
  };

  const st = protectionState(policy);
  const mech = mechanismFor(caps, ns, row.name);
  const quiesce = quiesceHint(machineEntry(caps, ns, row.name));
  return (
    <div className="form">
      <SnapshotBanner ns={ns} name={row.name} compact />
      {err && <div className="ops-err">{err}</div>}
      {msg && <div className="frow"><span>{msg}</span></div>}
      <div className="frow prot-row">
        <label>Protection</label>
        <span><span className={`badge-pill ${st.tone}`}>{st.label}</span> <small>{st.detail}</small></span>
      </div>
      {mech.mechanism !== 'unknown' && (
        <div className="frow">
          <label>Next snapshot</label>
          <span>{mech.mechanism === 'none' ? 'Not possible yet (see above)' : mech.label}</span>
        </div>
      )}
      {quiesce && <small className="ops-hint">{quiesce}</small>}
      {(policy?.schedules || []).map((s) => (
        <div className="frow" key={s.name}>
          <label>{s.name}</label>
          <span className="mono">
            {s.cron} · {retentionLabel(s)} · {s.enabled ? 'active' : 'paused'} · last {s.last_status}
            {s.next_run ? ` · next ${s.next_run}` : ''}
          </span>
        </div>
      ))}
      {snaps.map((s) => (
        <div className="frow" key={`${s.kind}-${s.name}`}>
          <label>{s.type}</label>
          <span className="mono">
            {s.name} · {s.status}
            {s.size ? ` · ${s.size}` : ''}
            {s.age !== '—' ? ` · ${s.age}` : ''}
            {s.reason && <span className="snap-reason"> · {s.reason}</span>}
            {canWrite && (
              <>
                {' '}
                <button className="btn sm secondary" onClick={() => restore(s)}>{s.kind === 'vm-state' ? 'Restore' : 'Restore to new machine'}</button>{' '}
                <button className="btn sm secondary" onClick={() => remove(s)}>Delete</button>
              </>
            )}
          </span>
        </div>
      ))}
      {canWrite && (
        <div className="frow">
          <label />
          <button className="btn sm secondary" onClick={take} disabled={busy}>{busy ? 'Working…' : 'Take snapshot'}</button>
        </div>
      )}
      {policy && !policy.protected && !err && mech.mechanism === 'disk' && <small className="ops-hint">Create a schedule from the Snapshot schedules page.</small>}
      {policy && !policy.protected && !err && mech.mechanism !== 'disk' && <small className="ops-hint">Schedules take disk snapshots only; checkpoints are taken by hand.</small>}
    </div>
  );
}
