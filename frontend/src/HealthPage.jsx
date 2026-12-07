import { useCallback, useEffect, useState } from 'react';
import { Check, AlertTriangle, XCircle, RefreshCw } from 'lucide-react';
import { healthApi } from './api.js';
import { normRole } from './roles.js';
import { plain } from './glossary.js';
import { PageHero } from './PageHero.jsx';
import { sortChecks, summarize, fixOutcome, canPressFix, STATUS_WORD } from './healthView.js';
import './health.css';

const ICON = { ok: Check, warn: AlertTriangle, fail: XCircle };

function Card({ check, role, onFixed }) {
  const [stage, setStage] = useState('idle'); // idle | confirm | running
  const [outcome, setOutcome] = useState(null);
  const Icon = ICON[check.status] || AlertTriangle;
  const fix = check.fix;

  const run = async () => {
    setStage('running');
    let res = null;
    let err = null;
    try {
      res = await healthApi.fix(fix.id);
    } catch (e) {
      // 4xx/5xx bodies carry a message; request() puts it on the error
      err = e;
    }
    setOutcome(fixOutcome(res, err));
    setStage('idle');
    onFixed();
  };

  return (
    <article className={`hc ${check.status}`}>
      <header>
        <span className="hc-ico"><Icon size={26} strokeWidth={2.2} /></span>
        <div>
          <h3>{plain(check.title)}</h3>
          <span className="hc-word">{STATUS_WORD[check.status]}</span>
        </div>
      </header>
      <p>{plain(check.plain_english)}</p>

      {fix && stage === 'idle' && !outcome && (
        <button type="button" className="hc-btn" disabled={!canPressFix(role, fix)} onClick={() => setStage('confirm')} title={canPressFix(role, fix) ? '' : 'Only an administrator can do this.'}>
          {fix.safe ? 'Fix it' : fix.label}
        </button>
      )}

      {fix && stage === 'confirm' && (
        <div className="hc-confirm" role="alertdialog" aria-label="Confirm">
          <b>What will change</b>
          <p>{plain(fix.will_change)}</p>
          <div className="hc-row">
            <button type="button" className="hc-btn" onClick={run}>{fix.safe ? 'Yes, fix it' : 'Show the command'}</button>
            <button type="button" className="hc-btn ghost" onClick={() => setStage('idle')}>Cancel</button>
          </div>
        </div>
      )}

      {stage === 'running' && <p className="hc-busy"><RefreshCw size={14} className="spin" /> Working&hellip;</p>}

      {outcome && (
        <div className={`hc-out ${outcome.kind}`} role="status">
          <p>{plain(outcome.message)}</p>
          {outcome.kind === 'command' && (
            <pre><code>{outcome.command}</code></pre>
          )}
          <button type="button" className="hc-link" onClick={() => setOutcome(null)}>Dismiss</button>
        </div>
      )}
    </article>
  );
}

export function HealthPage({ user }) {
  const role = normRole(user?.role);
  const [checks, setChecks] = useState(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    setBusy(true);
    try {
      setChecks(await healthApi.checks());
      setError('');
    } catch (e) {
      setError(e.network ? 'Could not reach Veyron.' : e.message || 'Could not load the checks.');
    } finally {
      setBusy(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const sum = summarize(checks);
  return (
    <div className="health-page">
      <PageHero kicker="Operations" title="Health" lede="Is everything working? Each card says what it checks in plain words." onRefresh={load} busy={busy} />
      <section className={`hp-sum ${sum.tone}`} aria-live="polite">
        <h2>{error ? 'Could not check.' : sum.headline}</h2>
        {error && <p>{error}</p>}
      </section>
      <div className="hp-grid">
        {sortChecks(checks).map((c) => (
          <Card key={c.id} check={c} role={role} onFixed={load} />
        ))}
      </div>
    </div>
  );
}
