import { useEffect, useState } from 'react';
import { sectionLines } from './blastRadius.js';

/** The answer for every target asked about. */
export function ImpactReport({ result }) {
  return (
    <>
      {result.asked.map(({ label, report, error }) => (
        <div key={label}>
          {result.asked.length > 1 && <p className="impact-target mono">{label}</p>}
          {error ? <p className="impact-unknown" role="alert">Could not check what this affects: {error}</p>
            : report.sections.map((s) => (
              <div key={s.id} className="impact-section">
                <p className="impact-title" title={`Looked at: ${s.checked}`}>{s.title}</p>
                <ul>{sectionLines(s).map((l) => <li key={l.text} className={`impact-${l.tone}`}>{l.text}</li>)}</ul>
                <p className="impact-scope">Looked at: {s.checked}.</p>
              </div>
            ))}
        </div>
      ))}
      {result.skipped > 0 && <p className="impact-unknown">{result.skipped} more not checked.</p>}
    </>
  );
}

/** "What this affects", read when the question is shown. `source` returns the result. */
export function Impact({ source }) {
  const [state, setState] = useState({});
  useEffect(() => {
    let alive = true;
    Promise.resolve(source()).then(
      (result) => alive && setState({ result }),
      (e) => alive && setState({ error: e?.message || String(e) }),
    );
    return () => { alive = false; };
  }, [source]);
  return (
    <section className="impact" aria-label="What this affects" aria-live="polite">
      <b>What this affects</b>
      {state.result ? <ImpactReport result={state.result} />
        : <p className={state.error ? 'impact-unknown' : 'impact-scope'}>{state.error ? `Could not check what this affects: ${state.error}` : 'Checking…'}</p>}
    </section>
  );
}
