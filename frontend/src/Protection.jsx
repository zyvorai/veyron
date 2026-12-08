import { Fragment, useCallback, useEffect, useState, useContext } from 'react';
import { api, unwrap } from './api.js';
import { confirmDestroy, deletePrompt } from './destructive.js';
import { retentionLabel, protectionState } from './snapshotSchedules.js';
import { askConfirm, askText, notice } from './Dialogs.jsx';
import { InstallCommands, useCapabilityState } from './SnapshotBanner.jsx';
import { bannerModel, canRestore, machineEntry, mechanismFor, protectionRows, protectionVerdict, quiesceHint, restorePlan, snapshotFailure, validMachineName } from './snapshotCaps.js';
import './protection.css';
import { useIsAdmin, SavingContext } from './roles.js';
import { ErrorHelp, RemedyPanel } from './RemedyPanel.jsx';
import { cycleFirst, lostControl } from './attention.js';
import { UNFINISHED, savingWhy } from './inFlight.js';

/** "name · Failed: reason" for a recent snapshot; a failed one is never shown as ready or pending. */
export function snapshotLine(s) {
  const state = s.ready ? 'ready' : s.phase || 'pending';
  return `${s.name} · ${state}${s.reason && !s.ready ? `: ${s.reason}` : ''}`;
}

/** The short answer and the one action that goes with it. */
export function ProtectionVerdict({ verdict, canWrite, busy, onTake, onRecheck }) {
  return (
    <div className={`prot-verdict ${verdict.tone}`} role="status">
      <b>{verdict.title}</b>
      {verdict.hint && <p>{verdict.hint}</p>}
      <div className="prot-verdict-acts">
        {canWrite && (
          <button className="btn sm primary" onClick={onTake} disabled={busy}>{busy ? 'Working…' : verdict.action}</button>
        )}
        {onRecheck && <button className="btn sm secondary" onClick={onRecheck}>Check again</button>}
      </div>
    </div>
  );
}

/** Everything technical, collapsed: the reasons per mechanism, the way forward and install commands. */
export function ProtectionDetails({ verdict, banner, notes = [] }) {
  const shownNotes = notes.filter(Boolean);
  if (!verdict.reasons.length && !banner && !shownNotes.length) return null;
  return (
    <details className="prot-details">
      <summary>Details</summary>
      {verdict.reasons.map(([label, state, reason]) => (
        <p key={label}>
          <b>{label}: {state === 'yes' ? 'works' : state === 'no' ? 'not available' : 'unconfirmed'}.</b> {reason}
        </p>
      ))}
      {banner?.missing?.length > 0 && <p><b>Missing:</b> {banner.missing.join(', ')}</p>}
      {banner?.snippet && verdict.disk === 'no' && <p>{banner.fix}</p>}
      {shownNotes.map((n) => <p key={n}>{n}</p>)}
      {banner?.snippet && verdict.disk === 'no' && <InstallCommands snippet={banner.snippet} note={banner.note} />}
    </details>
  );
}

/** VM page tab: snapshots of both kinds, schedules covering the VM, and what is missing. */
export function VmProtection({ row, canWrite }) {
  const admin = useIsAdmin(); // the restore routes are administrator only
  const ns = row.ns || 'default';
  const { caps, failed, reload } = useCapabilityState();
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
    } catch (e) {
      setSnaps([]);
      setErr(`Could not list this machine’s snapshots: ${e?.message || e}`);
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
      await reload(true);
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

  const requested = useContext(SavingContext).has(`${ns}/${row.name}`);
  const unfinished = snaps.some((s) => UNFINISHED.test(s.status));
  const saving = busy || requested || unfinished;
  // Follow a save or restore until the list says how it ended.
  useEffect(() => {
    if (!unfinished) return undefined;
    const t = setInterval(load, 5000);
    return () => clearInterval(t);
  }, [unfinished, load]);

  const st = protectionState(policy);
  const mech = mechanismFor(caps, ns, row.name);
  const lost = lostControl(row);
  const verdict = lost
    ? { ...protectionVerdict(caps, ns, row.name, { failed }), tone: 'warn', title: 'Needs a power cycle first', hint: cycleFirst(row.name) }
    : protectionVerdict(caps, ns, row.name, { failed });
  const banner = bannerModel(caps, { ns, name: row.name });
  const quiesce = quiesceHint(machineEntry(caps, ns, row.name));
  return (
    <div className="form">
      <ProtectionVerdict
        verdict={verdict}
        canWrite={canWrite && !lost}
        busy={saving}
        onTake={take}
        onRecheck={(caps || failed) && (verdict.checkpoint === 'unknown' || verdict.disk === 'unknown') ? () => reload(true) : undefined}
      />
      {err && <div className="ops-err">{err}</div>}
      <ErrorHelp message={err} ns={ns} name={row.name} />
      {/* Full width: inside a form row it was squeezed into the label column. */}
      {msg && <p className="ops-hint" role="status">{msg}</p>}
      <div className="frow prot-row">
        <label>Schedule</label>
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
      {snaps.map((s) => (
        <Fragment key={`${s.kind}-${s.name}`}>
        <div className="frow">
          <label>{s.type}</label>
          <span className="mono">
            {s.name} · {s.status}
            {s.size ? ` · ${s.size}` : ''}
            {s.age !== '—' ? ` · ${s.age}` : ''}
            {s.reason && <span className="snap-reason"> · {s.reason}</span>}
            {canWrite && (
              <>
                {' '}
                {admin && (
                  <button
                    className="btn sm secondary"
                    disabled={saving || (lost && s.kind === 'vm-state')}
                    title={saving ? savingWhy(row.name) : lost && s.kind === 'vm-state' ? cycleFirst(row.name) : undefined}
                    onClick={() => restore(s)}
                  >{s.kind === 'vm-state' ? 'Restore' : 'Restore to new machine'}</button>
                )}{' '}
                <button className="btn sm secondary" disabled={UNFINISHED.test(s.status)} onClick={() => remove(s)}>Delete</button>
              </>
            )}
          </span>
        </div>
        <RemedyPanel kind="Snapshot" row={{ ...s, ns, vm: row.name }} vms={[row]} onChanged={load} />
        </Fragment>
      ))}
      <ProtectionDetails
        verdict={verdict}
        banner={banner}
        notes={[
          quiesce,
          policy && !policy.protected && !err && (mech.mechanism === 'disk'
            ? 'Create a schedule from the Snapshot schedules page.'
            : 'Schedules take disk snapshots only; checkpoints are taken by hand.'),
        ]}
      />
    </div>
  );
}
