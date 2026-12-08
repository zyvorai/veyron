import { useCallback, useEffect, useRef, useState } from 'react';
import { Wrench, Scale, Play, LogOut } from 'lucide-react';
import { askConfirm } from './Dialogs.jsx';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import { canAct } from './roles.js';
import {
  ACTION_LABEL,
  maintenanceError,
  memLabel,
  nodeMaintenanceState,
  orderedItems,
  planSummary,
  progressPct,
  ramPct,
  rebalanceRows,
  startState,
  stateInfo,
  vmCountsByNode,
} from './maintenance.js';
import './maintenance.css';

const POLL_MS = 4000;

function Bar({ pct }) {
  return (
    <div className="mt-bar" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100}>
      <div style={{ width: `${pct}%` }} />
    </div>
  );
}

function PlanTable({ plan }) {
  const items = orderedItems(plan);
  if (!items.length) return <p className="mt-hint">No VMs are running on this node.</p>;
  return (
    <table className="mt-table">
      <thead>
        <tr><th>VM</th><th>Memory</th><th>Action</th><th>Target</th><th>Why</th></tr>
      </thead>
      <tbody>
        {items.map((i) => (
          <tr key={`${i.namespace}/${i.name}`} className={i.action === 'blocked' ? 'bad' : ''}>
            <td className="mono">{i.namespace}/{i.name}</td>
            <td>{memLabel(i.memory_mib)}</td>
            <td>{ACTION_LABEL[i.action] || i.action}</td>
            <td className="mono">{i.target || '—'}</td>
            <td className="why">{i.reason}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function EnterDialog({ node, onClose, onStarted, showToast }) {
  const [allowCold, setAllowCold] = useState(false);
  const [acceptBlocked, setAcceptBlocked] = useState(false);
  const [plan, setPlan] = useState(null);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let live = true;
    setPlan(null);
    api
      .maintenancePlan(node, allowCold)
      .then((r) => live && setPlan(r.plan))
      .catch((e) => live && setErr(maintenanceError(e)));
    return () => {
      live = false;
    };
  }, [node, allowCold]);

  const st = startState(plan, { acceptBlocked });
  const sum = planSummary(plan);

  const confirm = async () => {
    setBusy(true);
    setErr('');
    try {
      await api.maintenanceStart(node, { allow_cold: allowCold, accept_blocked: acceptBlocked });
      showToast?.(`Evacuating ${node}`);
      onStarted();
    } catch (e) {
      setErr(maintenanceError(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mt-modal" role="dialog" aria-modal="true" aria-label={`Enter maintenance on ${node}`}>
      <div className="mt-sheet">
        <h3>Enter maintenance on <span className="mono">{node}</span></h3>
        <p className="mt-hint">
          The node is cordoned first, then every running VM is moved off it: live migration where it is allowed, a cold move only if you allow it.
          Nothing happens until you confirm, and nothing moves if another node cannot take the VMs.
        </p>
        {plan && (
          <div className="mt-tally">
            <span className="badge-pill info">{sum.live} live</span>
            <span className="badge-pill warn">{sum.cold} cold</span>
            <span className={`badge-pill ${sum.blocked ? 'err' : ''}`}>{sum.blocked} blocked</span>
            <span className="badge-pill">{sum.stopped} stopped</span>
          </div>
        )}
        {plan ? <PlanTable plan={plan} /> : !err && <p className="mt-hint">Planning…</p>}
        <label className="mt-check">
          <input type="checkbox" checked={allowCold} onChange={(e) => setAllowCold(e.target.checked)} />
          Allow cold migration (VM is stopped and restarted on the target) for VMs that cannot live-migrate
        </label>
        {sum.blocked > 0 && (
          <label className="mt-check">
            <input type="checkbox" checked={acceptBlocked} onChange={(e) => setAcceptBlocked(e.target.checked)} />
            Evacuate the rest and leave the blocked VMs on the node
          </label>
        )}
        {!st.ok && plan && <div className="ops-err">{st.reason}</div>}
        {err && <div className="ops-err">{err}</div>}
        <div className="acts">
          <button className="btn secondary" onClick={onClose}>Cancel</button>
          <button className="btn primary" disabled={!st.ok || busy} onClick={confirm}>
            <Play size={13} /> Cordon and evacuate
          </button>
        </div>
      </div>
    </div>
  );
}

function Progress({ status }) {
  if (!status || status.state === 'none') return null;
  const pct = progressPct(status);
  return (
    <div className="mt-progress">
      <Bar pct={pct} />
      <div className="mt-hint">
        {status.moved} of {status.total} VMs moved, {status.remaining} still running here.
      </div>
      {(status.inFlight || []).map((m) => {
        const r = ramPct(m);
        return (
          <div key={m.vm} className="mt-mig">
            <span className="mono">{m.vm}</span>
            <span>{m.strategy || 'migrating'} to <span className="mono">{m.target || '…'}</span></span>
            {r != null && <Bar pct={r} />}
            <span className="mt-hint">{m.phase || ''}</span>
          </div>
        );
      })}
      {(status.failed || []).map((m) => (
        <div key={m.vm} className="ops-err">{m.vm}: migration {m.phase || 'failed'}{m.message ? ` (${m.message})` : ''}</div>
      ))}
      {status.state === 'stalled' && (
        <div className="ops-err">Nothing is moving and VMs remain. Resolve the blocked or failed ones, then enter maintenance again to resume.</div>
      )}
    </div>
  );
}

function RebalanceCard({ admin, showToast }) {
  const [resp, setResp] = useState(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState('');

  const preview = async () => {
    setBusy(true);
    setErr('');
    try {
      setResp(await api.rebalance({ dry_run: true }));
    } catch (e) {
      setErr(maintenanceError(e));
    } finally {
      setBusy(false);
    }
  };
  const apply = async () => {
    const message = 'Starts live migrations for the moves in the preview. The plan is worked out again first, so it can differ if the cluster changed since.';
    if (!(await askConfirm({ title: 'Rebalance now?', message, confirmLabel: 'Migrate' }))) return;
    setBusy(true);
    setErr('');
    try {
      const r = await api.rebalance({ dry_run: false });
      showToast?.(`Started ${r.started?.length || 0} migration(s)`);
      setResp(r);
    } catch (e) {
      setErr(maintenanceError(e));
    } finally {
      setBusy(false);
    }
  };
  const rows = rebalanceRows(resp);
  const accepted = rows.filter((r) => r.ok).length;

  return (
    <section className="mt-card">
      <h3><Scale size={16} /> Rebalance</h3>
      <p className="mt-hint">
        Moves VMs off nodes that are stalling on CPU, memory or IO onto nodes with room. Preview first; applying runs live migrations, a couple at a time,
        and never touches cordoned nodes or VMs that are already migrating.
      </p>
      <div className="acts">
        <button className="btn secondary" disabled={busy} onClick={preview}>Preview</button>
        {admin && (
          <button className="btn primary" disabled={busy || !resp?.dry_run || accepted === 0} onClick={apply}>
            Apply {accepted || ''}
          </button>
        )}
      </div>
      {err && <div className="ops-err">{err}</div>}
      {resp && rows.length === 0 && <p className="mt-hint">No node is under pressure, so there is nothing to move.</p>}
      {rows.length > 0 && (
        <table className="mt-table">
          <thead><tr><th>VM</th><th>From</th><th>To</th><th>Reason</th></tr></thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.vm} className={r.ok ? '' : 'skipped'}>
                <td className="mono">{r.vm}</td>
                <td className="mono">{r.from}</td>
                <td className="mono">{r.to}</td>
                <td className="why">{r.ok ? r.note : `Skipped: ${r.note}`}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {resp && !resp.dry_run && (resp.failed || []).map((f) => (
        <div key={f.vm} className="ops-err">{f.vm}: {f.error}</div>
      ))}
    </section>
  );
}

export function MaintenancePage({ user, showToast }) {
  const admin = canAct(user?.role, 'cordon');
  const [nodes, setNodes] = useState([]);
  const [statuses, setStatuses] = useState({});
  const [vmCounts, setVmCounts] = useState({});
  const [enter, setEnter] = useState(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState('');
  const timer = useRef(null);

  const load = useCallback(async () => {
    setBusy(true);
    try {
      const list = await api.listNodes();
      setNodes(list);
      api.listVms().then((v) => setVmCounts(vmCountsByNode(v))).catch(() => {});
      const next = {};
      await Promise.all(
        list.map(async (n) => {
          try {
            next[n.name] = await api.maintenanceStatus(n.name);
          } catch (e) {
            if (e?.status === 501) throw e;
          }
        }),
      );
      setStatuses(next);
      setErr('');
    } catch (e) {
      setErr(maintenanceError(e));
    } finally {
      setBusy(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const draining = Object.values(statuses).some((s) => s?.state === 'draining');
  useEffect(() => {
    if (!draining) return undefined;
    timer.current = setInterval(load, POLL_MS);
    return () => clearInterval(timer.current);
  }, [draining, load]);

  const exit = async (name) => {
    const message = 'The node is uncordoned so machines can be scheduled on it again, and any evacuation still running stops. Machines already moved stay where they are.';
    if (!(await askConfirm({ title: `End maintenance on ${name}?`, message, confirmLabel: 'End maintenance' }))) return;
    try {
      await api.maintenanceExit(name);
      showToast?.(`${name} is back in service`);
      load();
    } catch (e) {
      setErr(maintenanceError(e));
    }
  };

  return (
    <div className="chapter-page mt-page">
      <PageHero kicker="Compute" title="Maintenance" lede="Take a host out of service without taking its VMs down: see the plan, then cordon and evacuate. Bring it back when you are done." onRefresh={load} busy={busy} />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <section className="mt-card">
          <h3><Wrench size={16} /> Hosts</h3>
          <table className="mt-table">
            <thead><tr><th>Node</th><th>Status</th><th>VMs</th><th>Maintenance</th><th /></tr></thead>
            <tbody>
              {nodes.map((n) => {
                const s = statuses[n.name];
                const state = nodeMaintenanceState(n, s);
                const info = stateInfo(state);
                return (
                  <tr key={n.name}>
                    <td className="mono">{n.name}</td>
                    <td>{n.status}</td>
                    <td>{vmCounts[n.name] ?? n.vms ?? 0}</td>
                    <td>
                      <span className={`badge-pill ${info.tone}`}>{info.label}</span>
                      <Progress status={s} />
                    </td>
                    <td className="mt-acts">
                      {admin && state === 'none' && (
                        <button className="btn sm secondary" onClick={() => setEnter(n.name)}>Enter maintenance</button>
                      )}
                      {admin && (state === 'draining' || state === 'stalled') && (
                        <button className="btn sm secondary" onClick={() => setEnter(n.name)}>Resume</button>
                      )}
                      {admin && state !== 'none' && (
                        <button className="btn sm primary" onClick={() => exit(n.name)}><LogOut size={12} /> Exit maintenance</button>
                      )}
                    </td>
                  </tr>
                );
              })}
              {!nodes.length && <tr><td colSpan={5} className="mt-hint">No nodes.</td></tr>}
            </tbody>
          </table>
          {!admin && <p className="mt-hint">The admin role is required to change maintenance.</p>}
        </section>
        <RebalanceCard admin={admin} showToast={showToast} />
      </div>
      {enter && (
        <EnterDialog
          node={enter}
          showToast={showToast}
          onClose={() => setEnter(null)}
          onStarted={() => {
            setEnter(null);
            load();
          }}
        />
      )}
    </div>
  );
}
