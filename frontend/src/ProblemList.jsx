import { useState } from 'react';
import { CheckCircle, ChevronRight } from 'lucide-react';
import { Status } from './status.jsx';
import { canAct, canMutate } from './roles.js';
import './overview.css';

const SHOWN = 8;

/** Every problem with its action, first thing on Overview. */
export function ProblemList({ problems, role = 'readonly', onOpen, onFix, clear = true }) {
  const [all, setAll] = useState(false);
  if (!problems.length) {
    return clear ? (
      <div className="problems clear">
        <CheckCircle size={18} />
        <span>No degraded, failed or pending resources.</span>
      </div>
    ) : null;
  }
  const allowed = (fix) => fix
    && (fix.action !== 'uncordon' || canAct(role, 'uncordon'))
    && (fix.action !== 'power-cycle' || canMutate(role));
  return (
    <section className="problems" aria-label="Needs attention">
      <ul>
        {(all ? problems : problems.slice(0, SHOWN)).map((p) => (
          <li key={p.key}>
            <Status s={p.status} />
            <div className="problem-what">
              <b>{p.name}</b>
              <small>{p.kind} · {p.why}</small>
            </div>
            <div className="problem-acts">
              {allowed(p.fix) && (
                <button className="btn sm primary" onClick={() => onFix(p)}>{p.fix.label}</button>
              )}
              {p.fix?.action !== 'failed-pods' && (
                <button className="btn sm secondary" onClick={() => onOpen(p)} aria-label={`Open ${p.kind} ${p.name}`}>
                  Open <ChevronRight size={13} />
                </button>
              )}
            </div>
          </li>
        ))}
      </ul>
      {problems.length > SHOWN && (
        <button className="btn sm secondary problems-more" onClick={() => setAll(!all)}>
          {all ? 'Show fewer' : `Show all ${problems.length}`}
        </button>
      )}
    </section>
  );
}
