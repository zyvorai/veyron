import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { mapHealth, needAttention, summaryText } from './leases.js';

/**
 * The health score per machine, with the reasons and what to try. The suggestions are text to
 * read and run yourself: this panel never changes a machine.
 */
export function MachineHealth() {
  const [state, setState] = useState({ rows: null, summary: null, error: '' });

  const load = useCallback(async () => {
    try {
      const r = await api.getMachineHealth();
      setState({ rows: (r.machines || []).map(mapHealth), summary: r.summary, error: '' });
    } catch (e) {
      setState({ rows: null, summary: null, error: e.message || String(e) });
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const { rows, summary, error } = state;
  const worst = rows ? needAttention(rows) : [];
  return (
    <section className="page-snap-banner" aria-label="Machine health">
      <div className="snap-banner info">
        <b>Machine health</b>
        {error && <p role="alert">Couldn’t load machine health. {error}</p>}
        {!error && rows === null && <p>Loading…</p>}
        {rows && <p>{summaryText(summary)}. The score comes from phase, conditions, FluxVM control, the guest agent, restarts, snapshot age and warning events. Suggestions only point at actions that already exist; nothing is run for you.</p>}
        {rows && worst.length === 0 && <p>Every machine scores 80 or more.</p>}
        {worst.map((h) => (
          <div key={h.id}>
            <p>
              <span className="mono">{h.ns}/{h.name}</span>: <b>{h.score}</b> ({h.status.toLowerCase()}, {h.phase})
            </p>
            <ul>
              {h.reasons.map((r, i) => (
                <li key={i}>-{r.points} {r.signal}: {r.detail}</li>
              ))}
              {h.notes.map((n, i) => (
                <li key={`n${i}`}>Note: {n}</li>
              ))}
            </ul>
            {h.repairs.length > 0 && (
              <ul>
                {h.repairs.map((r) => (
                  <li key={r.kind}>
                    Try: {r.title}. <span className="mono">{r.cli}</span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        ))}
        <div className="snap-banner-acts">
          <button type="button" className="btn sm secondary" onClick={load}>Refresh</button>
        </div>
      </div>
    </section>
  );
}
