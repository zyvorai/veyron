import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { retentionLabel, protectionState } from './snapshotSchedules.js';
import { askConfirm } from './Dialogs.jsx';

/** "name · Failed: reason" for a recent snapshot; a failed one is never shown as ready or pending. */
export function snapshotLine(s) {
  const state = s.ready ? 'ready' : s.phase || 'pending';
  return `${s.name} · ${state}${s.reason && !s.ready ? `: ${s.reason}` : ''}`;
}

/** Inspector tab: snapshot schedules covering a VM, recent snapshots, restore latest. */
export function VmProtection({ row, canWrite }) {
  const ns = row.ns || 'default';
  const [policy, setPolicy] = useState(null);
  const [err, setErr] = useState('');
  const [msg, setMsg] = useState('');

  const load = useCallback(async () => {
    setErr('');
    try {
      setPolicy(await api.vmSnapshotPolicy(ns, row.name));
    } catch (e) {
      setErr(e?.status === 501 ? 'Scheduled snapshots need the Kairon backend.' : e?.message || String(e));
    }
  }, [ns, row.name]);

  useEffect(() => {
    load();
  }, [load]);

  const restore = async () => {
    if (!policy?.latest_ready_snapshot) return;
    if (!(await askConfirm({ title: 'Please confirm', message: `Restore ${row.name} from ${policy.latest_ready_snapshot}? A disk snapshot restores into new volumes and a new VM; the original stays.`, confirmLabel: 'Restore' }))) return;
    try {
      await api.restoreSnapshot(ns, policy.latest_ready_snapshot);
      setMsg(`Restore of ${policy.latest_ready_snapshot} started.`);
    } catch (e) {
      setErr(e?.message || String(e));
    }
  };

  const st = protectionState(policy);
  return (
    <div className="form">
      {err && <div className="ops-err">{err}</div>}
      {msg && <div className="frow"><span>{msg}</span></div>}
      <div className="frow prot-row">
        <label>Protection</label>
        <span><span className={`badge-pill ${st.tone}`}>{st.label}</span> <small>{st.detail}</small></span>
      </div>
      {(policy?.schedules || []).map((s) => (
        <div className="frow" key={s.name}>
          <label>{s.name}</label>
          <span className="mono">
            {s.cron} · {retentionLabel(s)} · {s.enabled ? 'active' : 'paused'} · last {s.last_status}
            {s.next_run ? ` · next ${s.next_run}` : ''}
          </span>
        </div>
      ))}
      {(policy?.recent_snapshots || []).map((s) => (
        <div className="frow" key={s.name}>
          <label>{s.schedule ? 'Scheduled' : 'Manual'}</label>
          <span className="mono">{snapshotLine(s)}</span>
        </div>
      ))}
      {canWrite && policy?.latest_ready_snapshot && (
        <div className="frow">
          <label />
          <button className="btn sm secondary" onClick={restore}>Restore latest</button>
        </div>
      )}
      {policy && !policy.protected && !err && <small className="ops-hint">Create one from the Snapshot schedules page.</small>}
    </div>
  );
}
