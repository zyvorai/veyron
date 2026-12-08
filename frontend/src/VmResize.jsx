import { ErrorHelp } from './RemedyPanel.jsx';
import { useEffect, useMemo, useState } from 'react';
import { Maximize2 } from 'lucide-react';
import { api } from './api.js';
import { previewResize, resizeBody, resizeNote } from './resize.js';
import { askConfirm } from './Dialogs.jsx';
import { cycleFirst, lostControl } from './attention.js';

const errText = (e) => (e?.status === 501 ? 'Resize needs the Kairon backend.' : e?.message || String(e));

/** Inspector > Ops card: resize vCPUs and memory, hot when the machine allows it, else with a restart. */
export function VmResize({ row, onDone }) {
  const ns = row.ns || 'default';
  const name = row.name;
  const lost = lostControl(row);
  const [cur, setCur] = useState(null);
  const [cpus, setCpus] = useState('');
  const [memory, setMemory] = useState('');
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState('');
  const [done, setDone] = useState(null);

  const load = async () => {
    try {
      const i = await api.getVmResize(ns, name);
      setCur(i);
      setCpus(String(i.cpus));
      setMemory(i.memory);
      setErr('');
    } catch (e) {
      setCur(null);
      setErr(errText(e));
    }
  };
  useEffect(() => {
    setDone(null);
    load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ns, name]);

  const target = useMemo(() => ({ cpus: parseInt(cpus, 10) || undefined, memory: memory.trim() }), [cpus, memory]);
  const preview = cur ? previewResize(cur, cur.running, target) : null;
  const note = resizeNote(cur, preview, cpus, memory);

  const apply = async () => {
    if (!preview?.ok) return;
    const msg = preview.restart
      ? `Resize ${name}? It will be stopped, resized and started again.`
      : `Resize ${name} live?`;
    if (!(await askConfirm({ title: 'Please confirm', message: msg, confirmLabel: 'OK' }))) return;
    setBusy(true);
    setErr('');
    setDone(null);
    try {
      const r = await api.resizeVm(ns, name, resizeBody(cur, target, preview.restart ? 'cold' : 'auto'));
      setDone(r);
      await load();
      onDone?.('Resize');
    } catch (e) {
      setErr(errText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ops-block">
      <h4>
        <Maximize2 size={13} /> Resize
      </h4>
      {!cur ? (
        <p className="ops-hint">{err || 'Loading…'}</p>
      ) : (
        <>
          <p className="ops-hint">
            Now {cur.cpus} vCPU · {cur.memory}
            {cur.maxCpu || cur.maxMemory ? ` · live ceiling ${cur.maxCpu ?? '—'} vCPU / ${cur.maxMemory ?? '—'}` : ' · no live-resize ceiling'}
            {cur.instanceType ? ` · type ${cur.instanceType}` : ''}
          </p>
          <div className="ops-fields">
            <label>
              vCPUs
              <input value={cpus} inputMode="numeric" onChange={(e) => setCpus(e.target.value)} />
            </label>
            <label>
              Memory
              <input value={memory} onChange={(e) => setMemory(e.target.value)} placeholder="4Gi" />
            </label>
          </div>
          {note && (
            <p className="ops-hint" role="status">
              {note}
            </p>
          )}
          <button className="btn sm primary" disabled={busy || lost || !preview?.ok} onClick={apply}>
            {busy ? 'Resizing…' : preview?.ok && preview.restart ? 'Resize and restart' : 'Resize'}
          </button>
          {lost && <p className="ops-hint" role="status">{cycleFirst(name)}</p>}
        </>
      )}
      {done && (
        <p className="ops-hint" role="status">
          {done.in_progress
            ? `Resizing to ${done.cpus} vCPU · ${done.memory}… The machine is stopped, resized and started again; the machine list shows how it ends.`
            : `Resized to ${done.cpus} vCPU · ${done.memory} (${done.mode}${done.restarted ? ', restarted' : ''}).`}
        </p>
      )}
      {cur && err && <p className="ops-err">{err}</p>}
      <ErrorHelp message={err} ns={row.ns} name={row.name} />
    </div>
  );
}
