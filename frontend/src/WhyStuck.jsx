import { useState } from 'react';
import { api } from './api.js';

const VERDICT = { stuck: 'Stuck', not_stuck: 'Not stuck', unknown: 'Unknown' };

/** The answer of `GET /why`: one sentence per problem, with what it rests on. */
export function WhyReport({ report }) {
  return (
    <div className="why-report">
      <p><b>{VERDICT[report.verdict] || report.verdict}.</b>{report.findings?.length ? '' : ` ${report.summary}`}</p>
      {(report.findings || []).map((f) => (
        <div key={`${f.problem}/${f.container || ''}/${f.sentence}`} className="why-finding">
          <p>{f.sentence}</p>
          {f.pods?.length > 0 && <p className="cmd-note">{f.pods.length === 1 ? 'Pod' : `${f.pods.length} pods`}: {f.pods.join(', ')}</p>}
          <p><b>{f.cause_known ? 'Suggested fix' : 'Cause unknown. Next step'}:</b> {f.fix}</p>
          {/* With no known cause the evidence is the answer, so it is shown open. */}
          <details open={!f.cause_known}>
            <summary>Evidence</summary>
            <ul>{(f.evidence || []).map((e, i) => <li key={i} className="mono">{e.source}: {e.text}</li>)}</ul>
          </details>
        </div>
      ))}
      {report.read_errors?.length > 0 && (
        <p className="cmd-warn" role="alert">Not everything could be read: {report.read_errors.join('; ')}</p>
      )}
    </div>
  );
}

/** Asks only when clicked. `kind` is Pod, Deployment, StatefulSet or DaemonSet. */
export function WhyStuck({ ns, kind, name, label = 'Why is it stuck?' }) {
  const [state, setState] = useState(null);
  const ask = async () => {
    setState({ loading: true });
    try {
      setState({ report: await api.whyStuck(ns, kind, name) });
    } catch (e) {
      setState({ error: e?.message || String(e) });
    }
  };
  return (
    <div className="why-stuck">
      <button type="button" className="btn sm secondary" onClick={ask} disabled={state?.loading}>{state?.loading ? 'Checking…' : label}</button>
      {state?.error && <p className="cmd-warn" role="alert">Could not check, so it is unknown: {state.error}</p>}
      {state?.report && <WhyReport report={state.report} />}
    </div>
  );
}
