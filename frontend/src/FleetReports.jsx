import { useCallback, useEffect, useRef, useState } from 'react';
import { ShieldCheck, Server } from 'lucide-react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import {
  FAILOVER_NOTE, ageLabel, blockedRows, buildWhatIfBody, costLine, nPlusOneLine, whatIfHeadline, downloadText, fleetHeadline, nodeLine, protectionCsv, protectionHeadline, ratingInfo, verdictInfo,
} from './fleetReports.js';
import './maintenance.css';

function useReport(load) {
  const [state, setState] = useState({ data: null, err: '', busy: true });
  const run = useCallback(async () => {
    setState((s) => ({ ...s, busy: true }));
    try {
      setState({ data: await load(), err: '', busy: false });
    } catch (e) {
      setState((s) => ({ ...s, err: e.message || String(e), busy: false }));
    }
  }, [load]);
  useEffect(() => {
    run();
  }, [run]);
  return [state, run];
}

const EMPTY_FORM = { source: 'template', template: '', cpu: '', memoryGib: '', diskGib: '', count: '1', nodeAction: 'none', node: '' };

/** Read-only what-if: add machines and/or drain or cordon a node, then see if it fits and if N+1 holds. */
function WhatIfCard({ nodes }) {
  const [form, setForm] = useState(EMPTY_FORM);
  const [state, setState] = useState({ data: null, err: '', busy: false });
  const set = (k) => (e) => setForm((f) => ({ ...f, [k]: e.target.value }));
  const run = async (e) => {
    e.preventDefault();
    const { body, error } = buildWhatIfBody(form);
    if (error) {
      setState({ data: null, err: error, busy: false });
      return;
    }
    setState({ data: null, err: '', busy: true });
    try {
      setState({ data: await api.capacityWhatIf(body), err: '', busy: false });
    } catch (ex) {
      setState({ data: null, err: ex.message || String(ex), busy: false });
    }
  };
  const { data, err, busy } = state;
  const head = whatIfHeadline(data);
  const blocked = blockedRows(data);
  return (
    <section className="mt-card">
      <h3>What if?</h3>
      <p className="mt-hint">
        Can these machines be added, or can a node be drained or cordoned? Uses the same placement check as above; changes nothing.
      </p>
      <form onSubmit={run}>
        <p>
          <label>Add{' '}
            <select value={form.source} onChange={set('source')}>
              <option value="none">no machines</option>
              <option value="template">machines from a template</option>
              <option value="custom">machines of a size</option>
            </select>
          </label>{' '}
          {form.source === 'template' && (
            <input aria-label="Template" placeholder="template, e.g. ubuntu-24.04" value={form.template} onChange={set('template')} />
          )}
          {form.source === 'custom' && (
            <>
              <input aria-label="vCPUs" type="number" min="1" placeholder="vCPUs" value={form.cpu} onChange={set('cpu')} />{' '}
              <input aria-label="Memory GiB" type="number" min="0" step="any" placeholder="memory GiB" value={form.memoryGib} onChange={set('memoryGib')} />{' '}
              <input aria-label="Disk GiB" type="number" min="0" step="any" placeholder="disk GiB (optional)" value={form.diskGib} onChange={set('diskGib')} />
            </>
          )}
          {form.source !== 'none' && (
            <> <input aria-label="Count" type="number" min="0" max="500" placeholder="count" value={form.count} onChange={set('count')} /></>
          )}
        </p>
        <p>
          <label>Node{' '}
            <select value={form.nodeAction} onChange={set('nodeAction')}>
              <option value="none">leave as is</option>
              <option value="drain">drain (move its machines)</option>
              <option value="cordon">cordon (no new machines)</option>
            </select>
          </label>{' '}
          {form.nodeAction !== 'none' && (
            <select aria-label="Node name" value={form.node} onChange={set('node')}>
              <option value="">choose a node</option>
              {nodes.map((n) => <option key={n} value={n}>{n}</option>)}
            </select>
          )}
        </p>
        <button type="submit" className="btn sm" disabled={busy}>{busy ? 'Working...' : 'Run what-if'}</button>
      </form>
      {err && <div className="ops-err page-err" role="alert">{err}</div>}
      {data && (
        <>
          <p><span className={`badge-pill ${head.tone}`}>{data.fits ? 'Fits' : 'Does not fit'}</span> {head.text}</p>
          <p className="mt-hint">{nPlusOneLine(data)}</p>
          <p className="mt-hint">
            Free CPU and memory: {data.free_before.cpu_cores} cores, {data.free_before.memory_gib} GiB now; {data.free_after.cpu_cores} cores, {data.free_after.memory_gib} GiB after.
          </p>
          <p className="mt-hint">{costLine(data.cost)} {data.cost.note}</p>
          {blocked.length > 0 && (
            <table className="mt-table">
              <thead><tr><th>Machine</th><th>Blocked by</th><th>Detail</th></tr></thead>
              <tbody>
                {blocked.map((b) => <tr key={b.key}><td className="mono">{b.what}</td><td>{b.reason}</td><td>{b.detail}</td></tr>)}
              </tbody>
            </table>
          )}
          {data.notes.map((t) => <p key={t} className="mt-hint">{t}</p>)}
          <p className="mt-hint">{data.verification} {data.basis}</p>
          <p className="mt-hint">Not evaluated:</p>
          <ul className="mt-hint">{data.blind_spots.map((t) => <li key={t}>{t}</li>)}</ul>
        </>
      )}
    </section>
  );
}

/** Lose-a-node what-if: can every running machine restart elsewhere? Read-only. */
export function FailoverPage() {
  const [node, setNode] = useState('');
  const load = useCallback(() => api.failoverHeadroom(node), [node]);
  const [{ data, err, busy }, reload] = useReport(load);
  const head = fleetHeadline(data);
  // The what-if form always offers every node, even while the report is narrowed to one.
  const allNodes = useRef([]);
  if (data && !node) allNodes.current = data.nodes.map((n) => n.node);
  return (
    <div className="chapter-page mt-page">
      <PageHero
        kicker="Compute"
        title="Failover check"
        lede="If a node failed, could every running machine restart on another node? Reads node capacity, placement rules and storage; changes nothing."
        onRefresh={reload}
        busy={busy}
      />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        {data && (
          <section className="mt-card">
            <h3><Server size={16} /> Fleet</h3>
            <p><span className={`badge-pill ${head.tone}`}>{data.fleet.n_plus_1 ? 'N+1' : 'Not N+1'}</span> {head.text}</p>
            <p className="mt-hint">
              {data.fleet.nodes} node{data.fleet.nodes === 1 ? '' : 's'} ({data.fleet.ready_nodes} ready), {data.fleet.running_machines} running machine
              {data.fleet.running_machines === 1 ? '' : 's'}; free now {data.fleet.free_cpu_cores} cores and {data.fleet.free_memory_gib} GiB.
            </p>
            {data.storage_note && <p className="mt-hint" role="alert">{data.storage_note}</p>}
            <p className="mt-hint">{FAILOVER_NOTE} {data.basis}</p>
            <label className="mt-hint">
              Show{' '}
              <select value={node} onChange={(e) => setNode(e.target.value)}>
                <option value="">every node</option>
                {(node ? [node] : data.nodes.map((n) => n.node)).map((n) => <option key={n} value={n}>{n}</option>)}
              </select>
            </label>
          </section>
        )}
        {data && <WhatIfCard nodes={allNodes.current} />}
        {data?.nodes.map((n) => (
          <section className="mt-card" key={n.node}>
            <h3>
              If <span className="mono">{n.node}</span> failed{' '}
              <span className={`badge-pill ${n.survivable ? 'ok' : 'err'}`}>{n.survivable ? 'Survivable' : 'Machines stranded'}</span>
            </h3>
            <p className="mt-hint">{nodeLine(n)}</p>
            {n.machines.length > 0 && (
              <table className="mt-table">
                <thead><tr><th>Machine</th><th>vCPU</th><th>Memory</th><th>Result</th><th>Restarts on / why not</th></tr></thead>
                <tbody>
                  {n.machines.map((m) => {
                    const v = verdictInfo(m);
                    return (
                      <tr key={`${m.namespace}/${m.name}`}>
                        <td className="mono">{m.namespace}/{m.name}</td>
                        <td>{m.cpu_cores}</td>
                        <td>{m.memory_gib} GiB</td>
                        <td><span className={`badge-pill ${v.tone}`}>{v.label}</span></td>
                        <td>{m.target || m.reason}{(m.notes || []).map((t) => <div key={t} className="mt-hint">{t}</div>)}</td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </section>
        ))}
      </div>
    </div>
  );
}

/** Is each machine protected? Backups, schedule, snapshot and self-healing, with reasons. */
export function ProtectionReportPage() {
  const load = useCallback(() => api.protectionReport(), []);
  const [{ data, err, busy }, reload] = useReport(load);
  const exportJson = () => downloadText('protection-report.json', `${JSON.stringify(data, null, 2)}\n`, 'application/json');
  const exportCsv = () => downloadText('protection-report.csv', protectionCsv(data), 'text/csv;charset=utf-8');
  return (
    <div className="chapter-page mt-page">
      <PageHero
        kicker="Storage and network"
        title="Protection report"
        lede="For each machine: the last successful backup, whether a schedule keeps it fresh, whether a snapshot exists and whether self-healing covers it. Anything that could not be read says unknown."
        onRefresh={reload}
        busy={busy}
      />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        {data && (
          <section className="mt-card">
            <h3><ShieldCheck size={16} /> Summary</h3>
            <p>{protectionHeadline(data)}</p>
            {data.unreadable.length > 0 && <p className="mt-hint" role="alert">Could not read: {data.unreadable.join(', ')}.</p>}
            <p className="mt-hint">
              A backup older than {data.max_backup_age_hours} hours counts as stale. {data.basis}
            </p>
            <button type="button" className="btn sm secondary" onClick={exportCsv}>Export CSV</button>{' '}
            <button type="button" className="btn sm secondary" onClick={exportJson}>Export JSON</button>
          </section>
        )}
        {data && (
          <section className="mt-card">
            {data.machines.length === 0 ? <p className="mt-hint">No machines.</p> : (
              <table className="mt-table">
                <thead><tr><th>Machine</th><th>Rating</th><th>Last backup</th><th>Schedule</th><th>Snapshot</th><th>Self-healing</th><th>Why</th></tr></thead>
                <tbody>
                  {data.machines.map((m) => {
                    const r = ratingInfo(m.rating);
                    return (
                      <tr key={`${m.namespace}/${m.name}`}>
                        <td className="mono">{m.namespace}/{m.name}</td>
                        <td><span className={`badge-pill ${r.tone}`}>{r.label}</span></td>
                        <td>{m.last_backup ? `${ageLabel(m.backup_age_hours)} ago` : m.backup === 'unknown' ? 'unknown' : 'never'}{m.backup === 'stale' ? ' (stale)' : ''}</td>
                        <td>{m.schedule}</td>
                        <td>{m.snapshot}</td>
                        <td>{m.self_healing.replace('_', ' ')}</td>
                        <td>{[...m.reasons, ...m.notes].join(' ')}</td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </section>
        )}
      </div>
    </div>
  );
}
