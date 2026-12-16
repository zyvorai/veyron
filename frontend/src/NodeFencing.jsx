import { useCallback, useEffect, useState } from 'react';
import { ShieldAlert } from 'lucide-react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { canMutate, normRole } from './roles.js';
import { PageHero } from './PageHero.jsx';
import {
  FENCE_NOTE, FENCE_WARNING, canFence, fenceBody, fenceFields, fenceStatusInfo, isStale, machineVerdict, notReadyLabel,
  planSummary, reasonLabel, stepInfo, unfenceBody, unfenceFields,
} from './nodeFencing.js';
import './maintenance.css';

/** Manual node fencing: dry run, typed confirmation, attestation. Never automatic. */
export function NodeFencingPage({ role, onToast }) {
  const mutate = canMutate(role);
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ data: null, err: '', busy: true });
  const [plans, setPlans] = useState({});
  const [records, setRecords] = useState({});

  const load = useCallback(async () => {
    try {
      const data = await api.fenceOverview();
      setState({ data, err: '', busy: false });
      const active = (data.nodes || []).filter((n) => n.fence_status);
      const got = {};
      await Promise.all(active.map(async (n) => {
        try {
          got[n.node] = await api.fenceRecord(n.node);
        } catch {
          // No record yet: the overview already says so.
        }
      }));
      setRecords(got);
    } catch (e) {
      setState((s) => ({ ...s, err: e.message || String(e), busy: false }));
    }
  }, []);

  useEffect(() => {
    load();
    const t = setInterval(load, 10_000);
    return () => clearInterval(t);
  }, [load]);

  const plan = async (node, exclude = false) => {
    try {
      const p = await api.planFence(node, { exclude_protected: exclude });
      setPlans((x) => ({ ...x, [node]: p }));
    } catch (e) {
      setPlans((x) => ({ ...x, [node]: null }));
      onToast?.(e.message || String(e), true);
    }
  };

  const fence = async (node) => {
    const p = plans[node];
    if (!canFence(p)) return;
    const form = await askForm({
      title: `Fence node ${node}`,
      message: `${FENCE_WARNING} The node will be cordoned and marked, then ${p.items.length} machine(s) restart elsewhere in priority order.`,
      confirmLabel: 'Continue',
      fields: fenceFields(node),
    });
    if (!form) return;
    try {
      const done = await confirmDestroy(
        {
          title: `Fence ${node} and restart ${p.items.length} machine(s)?`,
          message: `You say ${node} is powered off. Veyron cannot check. If it is not, machines will run twice and can corrupt their disks. ${FENCE_NOTE}`,
          confirmLabel: 'Fence node',
        },
        (d) => d.fenceNode(node, fenceBody(form, p)),
      );
      if (done) {
        setPlans((x) => ({ ...x, [node]: null }));
        await load();
        onToast?.('Fence started. veyron-api restarts the machines one group at a time.');
      }
    } catch (e) {
      if (isStale(e)) {
        onToast?.('The cluster changed since the dry run. Review the new plan before confirming.', true);
        await plan(node, p.exclude_protected);
      } else onToast?.(e.message || String(e), true);
    }
  };

  const unfence = async (node) => {
    const form = await askForm({
      title: `Unfence node ${node}`,
      message: 'Clears the fence mark and uncordons the node if the fence cordoned it. Machines already restarted elsewhere stay there. Before the node boots again, make sure it cannot start old copies of them.',
      confirmLabel: 'Continue',
      fields: unfenceFields(node),
    });
    if (!form) return;
    try {
      const done = await confirmDestroy(
        { title: `Unfence ${node}?`, message: `Remove the fence from ${node}.`, confirmLabel: 'Unfence' },
        (d) => d.unfenceNode(node, unfenceBody(form)),
      );
      if (done) await load();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const { data, err, busy } = state;
  return (
    <div className="chapter-page mt-page">
      <PageHero
        kicker="Compute"
        title="Node fencing"
        lede="For a node that is dead or unreachable: restart its machines on other nodes, lowest restart priority first. You start it, step by step; nothing here is automatic."
        onRefresh={load}
        busy={busy}
      />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <section className="mt-card" role="alert">
          <h3><ShieldAlert size={16} /> Danger: split-brain</h3>
          <p>{FENCE_WARNING}</p>
          <p className="mt-hint">{FENCE_NOTE} Restart order: <span className="mono">veyron.io/restart-priority</span> on the machine (a number, lower first, default 100). Machines labelled <span className="mono">veyron.io/protected=true</span> go last.</p>
          {!admin && <p className="mt-hint">Only an admin can fence or unfence a node.</p>}
        </section>
        {data?.nodes.length === 1 && (
          <section className="mt-card">
            <p className="mt-hint">This cluster has one node. Fencing it is refused: there is no other node to restart onto.</p>
          </section>
        )}
        {data?.nodes.map((n) => {
          const p = plans[n.node];
          const rec = records[n.node];
          const st = fenceStatusInfo(n.fence_status);
          return (
            <section className="mt-card" key={n.node}>
              <h3>
                <span className="mono">{n.node}</span>{' '}
                <span className={`badge-pill ${n.ready_status === 'True' ? 'ok' : 'err'}`}>
                  {n.ready_status === 'True' ? 'Ready' : `Not Ready${n.ready_status ? ` (${n.ready_status})` : ''}`}
                </span>
                {n.fenced_at && <span className="badge-pill warn">Fenced</span>}
                {st && <span className={`badge-pill ${st.tone}`}>{st.label}</span>}
              </h3>
              <p className="mt-hint">
                Not Ready for {notReadyLabel(n.not_ready_seconds)}{n.ready_reason ? ` (${n.ready_reason})` : ''}.{' '}
                {n.schedulable ? 'Schedulable.' : 'Cordoned.'}
                {n.fenced_at ? ` Fenced ${n.fenced_at} by ${n.fenced_by || 'unknown'}.` : ''}
              </p>
              {n.refusal && <p className="mt-hint">{n.refusal}</p>}
              {n.machines.length > 0 && (
                <table className="mt-table">
                  <thead><tr><th>Machine</th><th>Phase</th><th>Restart priority</th><th>Could restart elsewhere</th><th>Where / why not</th></tr></thead>
                  <tbody>
                    {n.machines.map((m) => {
                      const v = machineVerdict(m);
                      return (
                        <tr key={`${m.namespace}/${m.name}`}>
                          <td className="mono">{m.namespace}/{m.name}{m.protected ? ' (protected)' : ''}</td>
                          <td>{m.phase}</td>
                          <td>{m.priority}</td>
                          <td><span className={`badge-pill ${v.tone}`}>{v.label}</span></td>
                          <td>{m.target_hint || m.reason || ''}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
              {mutate && !n.fenced_at && (
                <div className="acts">
                  <button type="button" className="btn sm secondary" disabled={!n.can_plan} onClick={() => plan(n.node)}>
                    Plan a fence (dry run)
                  </button>
                </div>
              )}
              {p && (
                <div>
                  <p><b>Dry run.</b> {planSummary(p)} Plan hash <span className="mono">{p.plan_hash.slice(0, 12)}</span>.</p>
                  <table className="mt-table">
                    <thead><tr><th>Order</th><th>Machine</th><th>Priority</th><th>Target hint</th></tr></thead>
                    <tbody>
                      {p.items.map((i) => (
                        <tr key={`${i.namespace}/${i.name}`}>
                          <td>{i.order}</td>
                          <td className="mono">{i.namespace}/{i.name}</td>
                          <td>{i.priority}{i.protected ? ' (protected, last)' : ''}</td>
                          <td>{i.target_hint || '—'}{(i.notes || []).map((t) => <div key={t} className="mt-hint">{t}</div>)}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                  {p.skipped.map((s) => (
                    <p key={`${s.namespace}/${s.name}`} className="mt-hint">
                      Stays on the node: <span className="mono">{s.namespace}/{s.name}</span> ({reasonLabel(s.reason_code)}). {s.reason}
                    </p>
                  ))}
                  <div className="acts">
                    <button type="button" className="btn sm" disabled={!admin} onClick={() => fence(n.node)}>
                      Fence {n.node}…
                    </button>
                    <button type="button" className="btn sm secondary" onClick={() => setPlans((x) => ({ ...x, [n.node]: null }))}>
                      Discard plan
                    </button>
                  </div>
                </div>
              )}
              {rec && (
                <div>
                  <p className="mt-hint">
                    Requested {rec.requested_at} by {rec.requested_by}. {rec.reason}
                  </p>
                  <table className="mt-table">
                    <thead><tr><th>Order</th><th>Machine</th><th>State</th><th>Running on</th><th>Message</th></tr></thead>
                    <tbody>
                      {rec.steps.map((s) => {
                        const si = stepInfo(s.state);
                        return (
                          <tr key={`${s.namespace}/${s.name}`}>
                            <td>{s.order}</td>
                            <td className="mono">{s.namespace}/{s.name}</td>
                            <td><span className={`badge-pill ${si.tone}`}>{si.label}</span></td>
                            <td>{s.placed_on || '—'}</td>
                            <td>{s.message || ''}</td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
              {admin && (n.fenced_at || n.fence_status === 'fencing') && (
                <div className="acts">
                  <button type="button" className="btn sm secondary" onClick={() => unfence(n.node)}>Unfence {n.node}…</button>
                </div>
              )}
            </section>
          );
        })}
      </div>
    </div>
  );
}
