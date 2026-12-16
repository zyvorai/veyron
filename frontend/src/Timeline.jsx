import { useCallback, useEffect, useMemo, useState } from 'react';
import { History as HistoryIcon, X } from 'lucide-react';
import { api } from './api.js';
import { PageHero } from './PageHero.jsx';
import {
  PRESETS, atRows, diffHeadline, diffRows, emptyNote, gapSegments, historyLine, sliderBounds, stamp, unixToIso,
} from './timeline.js';
import './maintenance.css';
import './timeline.css';

function MachineDrawer({ target, from, to, onClose }) {
  const [state, setState] = useState({ data: null, err: '', busy: true });
  useEffect(() => {
    let live = true;
    setState({ data: null, err: '', busy: true });
    api.timelineMachine(target.ns, target.name, from, to)
      .then((data) => live && setState({ data, err: '', busy: false }))
      .catch((e) => live && setState({ data: e.data || null, err: e.message || String(e), busy: false }));
    return () => { live = false; };
  }, [target, from, to]);
  const { data, err, busy } = state;
  return (
    <aside className="tl-drawer" role="dialog" aria-label={`History of ${target.ns}/${target.name}`}>
      <div className="tl-drawer-head">
        <h3 className="mono">{target.ns}/{target.name}</h3>
        <button className="btn secondary" onClick={onClose} aria-label="Close history"><X size={14} /></button>
      </div>
      {busy && <p className="mt-hint">Loading...</p>}
      {err && <div className="ops-err page-err">{err}</div>}
      {data?.recorder && <p className="mt-hint">{data.recorder.summary}</p>}
      {data?.found && data.current && (
        <p className="mt-hint">Latest frame: {data.current.phase} on {data.current.node || '—'}, {data.current.cpu} vCPU / {data.current.mem}, restarts {data.current.restarts || 0}.</p>
      )}
      {data?.found && data.changes.length === 0 && <p className="mt-hint">No changes recorded between {stamp(data.from)} and {stamp(data.to)}.</p>}
      {data?.changes?.length > 0 && (
        <ul className="tl-list">
          {data.changes.map((c, i) => (
            <li key={`${c.unix}-${c.kind}-${i}`}><span className="mono">{stamp(c.at)}</span> {historyLine(c)}</li>
          ))}
        </ul>
      )}
      {data?.events?.length > 0 && (
        <>
          <h4>Events</h4>
          <ul className="tl-list">
            {data.events.map((e, i) => (
              <li key={`${e.at}-${i}`}><span className="mono">{stamp(new Date(e.at * 1000).toISOString())}</span> {e.type} {e.reason}: {e.message}</li>
            ))}
          </ul>
        </>
      )}
      {data?.gaps?.length > 0 && (
        <p className="mt-hint">Gaps in the recording: {data.gaps.map((g) => `${stamp(g.from)} to ${g.to ? stamp(g.to) : 'now'}`).join('; ')}</p>
      )}
    </aside>
  );
}

/** Cluster flight recorder: what the fleet looked like, and what changed. Read-only. */
export function TimelinePage() {
  const [preset, setPreset] = useState('6h');
  const [custom, setCustom] = useState({ from: '', to: '' });
  const range = custom.from ? { from: custom.from, to: custom.to || 'now' } : { from: preset, to: 'now' };
  const [diff, setDiff] = useState({ data: null, err: '', busy: true });
  const [frames, setFrames] = useState(null);
  const [slider, setSlider] = useState(null);
  const [at, setAt] = useState({ data: null, err: '' });
  const [machine, setMachine] = useState(null);

  const load = useCallback(async () => {
    setDiff((s) => ({ ...s, busy: true }));
    try {
      const [d, f] = await Promise.all([api.timelineDiff(range.from, range.to), api.timelineFrames(range.from, range.to)]);
      setDiff({ data: d, err: '', busy: false });
      setFrames(f);
    } catch (e) {
      setDiff((s) => ({ ...s, err: e.message || String(e), busy: false }));
    }
  }, [range.from, range.to]);
  useEffect(() => { load(); }, [load]);

  const bounds = useMemo(() => sliderBounds(diff.data?.recorder || frames?.recorder), [diff.data, frames]);
  useEffect(() => {
    if (!bounds) return undefined;
    const value = slider ?? bounds.max;
    const id = setTimeout(() => {
      api.timelineAt(unixToIso(value))
        .then((data) => setAt({ data, err: '' }))
        .catch((e) => setAt({ data: null, err: e.message || String(e) }));
    }, 250);
    return () => clearTimeout(id);
  }, [bounds, slider]);

  const rows = diffRows(diff.data);
  const note = emptyNote(diff.data?.recorder || frames?.recorder);
  const nowUnix = Math.floor(Date.now() / 1000);
  const stripFrom = frames?.from ? Date.parse(frames.from) / 1000 : nowUnix - 3600;
  const stripTo = frames?.to ? Date.parse(frames.to) / 1000 : nowUnix;
  const segs = gapSegments(frames?.gaps, stripFrom, stripTo, nowUnix);

  return (
    <div className="chapter-page mt-page">
      <PageHero
        kicker="Infrastructure"
        title="Time Machine"
        lede="A flight recorder for the fleet: machine phase, node, size, restarts and node state every few minutes, plus the events seen. Pick a moment to see the fleet then, or a range to see what changed. Gaps in the recording are shown, never filled in."
        onRefresh={load}
        busy={diff.busy}
      />
      {diff.err && <div className="ops-err page-err">{diff.err}</div>}
      <div className="mt-inner">
        <section className="mt-card">
          <h3><HistoryIcon size={16} /> Recording</h3>
          <p className="mt-hint">{(diff.data?.recorder || frames?.recorder)?.summary || 'Loading...'}</p>
          {note && <p className="mt-hint" role="status">{note}</p>}
          <p className="mt-hint">Numbers over time (CPU, memory) are not recorded here; the Prometheus-backed pages have them when it is configured.</p>
        </section>

        <section className="mt-card">
          <h3>Range</h3>
          <div className="tl-controls">
            <label>Preset{' '}
              <select value={preset} onChange={(e) => { setCustom({ from: '', to: '' }); setPreset(e.target.value); }}>
                {PRESETS.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
              </select>
            </label>
            <label>From{' '}
              <input type="datetime-local" value={custom.fromLocal || ''} onChange={(e) => setCustom((c) => ({ ...c, fromLocal: e.target.value, from: e.target.value ? new Date(e.target.value).toISOString() : '' }))} />
            </label>
            <label>To{' '}
              <input type="datetime-local" value={custom.toLocal || ''} onChange={(e) => setCustom((c) => ({ ...c, toLocal: e.target.value, to: e.target.value ? new Date(e.target.value).toISOString() : '' }))} />
            </label>
          </div>
          <div className="tl-strip" aria-label="Recording gaps in the range">
            {segs.map((s) => (
              <div key={s.from} className={`tl-gap${s.ongoing ? ' open' : ''}`} style={{ left: `${s.left}%`, width: `${s.width}%` }} title={`No frames from ${stamp(s.from)} to ${s.to ? stamp(s.to) : 'now'}`} />
            ))}
          </div>
          <p className="mt-hint">{segs.length ? `${segs.length} gap${segs.length === 1 ? '' : 's'} (shaded): the recorder was not running or could not read the cluster.` : 'No gaps in this range.'}</p>
        </section>

        <section className="mt-card">
          <h3>What changed</h3>
          <p className="mt-hint">{diffHeadline(diff.data)}</p>
          {(diff.data?.notes || []).map((n) => <p className="mt-hint" key={n}>{n}</p>)}
          {rows.length > 0 && (
            <table className="mt-table">
              <thead><tr><th>Change</th><th>Machine / node</th><th>Detail</th></tr></thead>
              <tbody>
                {rows.map((r) => (
                  <tr key={r.key}>
                    <td><span className={`badge-pill ${r.tone}`}>{r.kind}</span></td>
                    <td className="mono">
                      {r.ns ? <button className="btn-link" onClick={() => setMachine({ ns: r.ns, name: r.name })}>{r.ns}/{r.name}</button> : r.name}
                    </td>
                    <td>{r.detail}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {diff.data?.events?.length > 0 && (
            <>
              <h4>Events in the range</h4>
              <ul className="tl-list">
                {diff.data.events.slice(-50).map((e, i) => (
                  <li key={`${e.at}-${i}`}><span className="mono">{stamp(new Date(e.at * 1000).toISOString())}</span> {e.type} {e.kind}/{e.name} {e.reason}: {e.message}</li>
                ))}
              </ul>
            </>
          )}
        </section>

        <section className="mt-card">
          <h3>The fleet at a moment</h3>
          {!bounds && <p className="mt-hint">Nothing to scrub yet.</p>}
          {bounds && (
            <>
              <input
                type="range"
                aria-label="Moment to show"
                min={bounds.min}
                max={bounds.max}
                step={60}
                value={slider ?? bounds.max}
                onChange={(e) => setSlider(Number(e.target.value))}
              />
              <p className="mt-hint">{stamp(unixToIso(slider ?? bounds.max))}. {at.data?.message}</p>
            </>
          )}
          {at.err && <div className="ops-err page-err">{at.err}</div>}
          {at.data?.status === 'ok' && (
            <table className="mt-table">
              <thead><tr><th>Machine</th><th>Phase</th><th>Node</th><th>Size</th><th>Health</th></tr></thead>
              <tbody>
                {atRows(at.data).map((r) => (
                  <tr key={r.id}>
                    <td className="mono"><button className="btn-link" onClick={() => setMachine({ ns: r.ns, name: r.name })}>{r.id}</button></td>
                    <td>{r.phase}</td><td>{r.node}</td><td>{r.size}</td><td>{r.health}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {at.data?.status === 'ok' && at.data.nodes?.length > 0 && (
            <p className="mt-hint">{at.data.nodes.map((n) => `${n.name}: ${n.ready ? 'Ready' : 'NotReady'}, ${n.machines} machine${n.machines === 1 ? '' : 's'}`).join(' · ')}</p>
          )}
        </section>
      </div>
      {machine && <MachineDrawer target={machine} from={range.from} to={range.to} onClose={() => setMachine(null)} />}
    </div>
  );
}
