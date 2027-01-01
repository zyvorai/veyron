// The Logs tab of a machine's page: what the guest wrote to its serial console, which is where a
// boot that never finishes or a failed cloud-init says why.
import { useCallback, useEffect, useRef, useState } from 'react';
import { api } from './api.js';
import { LogsPanel } from './LogsPanel.jsx';

export const TAIL_CHOICES = [200, 500, 2000, 10000];

/** Terminal escape sequences and carriage returns are noise outside a terminal. */
export function cleanConsole(text) {
  return String(text ?? '')
    // eslint-disable-next-line no-control-regex
    .replace(/\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])/g, '')
    .replace(/\r+\n/g, '\n')
    .replace(/\r/g, '\n')
    // eslint-disable-next-line no-control-regex
    .replace(/[\x00-\x08\x0b-\x1f\x7f]/g, '');
}

/** Only the lines holding `needle`, ignoring case; all of them when it is empty. */
export function filterLines(text, needle) {
  const n = String(needle || '').trim().toLowerCase();
  if (!n) return text;
  const hits = text.split('\n').filter((l) => l.toLowerCase().includes(n));
  return hits.length ? hits.join('\n') : `No line contains “${needle.trim()}”.`;
}

export function VmLogs({ row }) {
  const ns = row.ns || 'default';
  const [tail, setTail] = useState(500);
  const [needle, setNeedle] = useState('');
  const [state, setState] = useState({ text: '', loading: true, error: '' });
  const latest = useRef(0);
  const box = useRef(null);

  const load = useCallback(async () => {
    const mine = ++latest.current;
    setState((s) => ({ ...s, loading: true, error: '' }));
    try {
      const text = cleanConsole(await api.vmLogs(ns, row.name, tail));
      if (mine === latest.current) setState({ text, loading: false, error: '' });
    } catch (e) {
      if (mine === latest.current) setState({ text: '', loading: false, error: `Could not read the console log: ${e?.message || e}` });
    }
  }, [ns, row.name, tail]);

  useEffect(() => {
    load();
  }, [load]);

  // The newest lines are the ones that matter.
  useEffect(() => {
    const el = box.current?.querySelector('.console-logs');
    if (el) el.scrollTop = el.scrollHeight;
  }, [state, needle]);

  const save = () => {
    const url = URL.createObjectURL(new Blob([state.text], { type: 'text/plain' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = `${row.name}-console.log`;
    a.click();
    URL.revokeObjectURL(url);
  };

  return (
    <div ref={box}>
      <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center', marginBottom: 8 }}>
        <input className="input" aria-label="Filter lines" placeholder="Filter lines" value={needle} onChange={(e) => setNeedle(e.target.value)} />
        <select className="input" aria-label="Lines to read" value={tail} onChange={(e) => setTail(Number(e.target.value))}>
          {TAIL_CHOICES.map((n) => <option key={n} value={n}>Last {n} lines</option>)}
        </select>
        <button className="btn sm secondary" disabled={state.loading} onClick={load}>Refresh</button>
        <button className="btn sm secondary" disabled={!state.text} onClick={save}>Download</button>
      </div>
      <LogsPanel text={filterLines(state.text, needle)} loading={state.loading} error={state.error} />
    </div>
  );
}
